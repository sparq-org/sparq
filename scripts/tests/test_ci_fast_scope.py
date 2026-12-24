#!/usr/bin/env python3
"""ci-fast may skip a test only when the change provably cannot affect it.

`ci_select.py`'s own suite covers the selection. This one covers the ci-fast wrapper
(when it must select everything) and how ci-fast.yml uses its outputs.
"""

import contextlib
import io
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path[:0] = [str(Path(__file__).resolve().parent), str(Path(__file__).resolve().parents[1])]
import ci_fast_scope  # noqa: E402
import ci_select  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()
WORKFLOW = ci_fast_scope.ROOT / ".github/workflows/ci-fast.yml"
CRATES = ["core", "engine", "server"]


def metadata(root: Path) -> dict:
    """core <- engine <- server, and a crate nothing depends on."""
    deps = {"core": [], "engine": ["core"], "server": ["engine"], "leaf": []}
    return {
        "workspace_root": str(root),
        "workspace_members": list(deps),
        "packages": [
            {"id": name, "name": name, "source": None,
             "manifest_path": f"{root}/crates/{name}/Cargo.toml",
             "dependencies": [{"name": dep} for dep in needs]}
            for name, needs in deps.items()
        ],
    }


class Scope(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.git("init", "-q", "-b", "main")
        (self.root / "ci").mkdir()
        (self.root / "ci/path-ownership.toml").write_text(
            '[[map]]\npattern = "notes/**"\nsafe = true\nreason = "prose"\n')
        self.commit("base")
        loader = patch.object(ci_select, "load_metadata", lambda *_: metadata(self.root))
        loader.start()
        self.addCleanup(loader.stop)

    def git(self, *args: str) -> str:
        return subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", *args],
            cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, name: str) -> None:
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", name)

    def make_merge(self, *paths: str) -> None:
        """Check out the merge GitHub tests: main moved on, the branch changed `paths`."""
        self.git("checkout", "-q", "-b", "pr")
        for path in paths:
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text("change\n")
        self.commit("change")
        self.git("checkout", "-q", "main")
        (self.root / "crates/core").mkdir(parents=True, exist_ok=True)
        (self.root / "crates/core/moved_on_main.rs").write_text("")
        self.commit("main moved")
        self.git("merge", "-q", "--no-ff", "-m", "merge", "pr")

    def affected(self, event: str = "pull_request", sha: str | None = None) -> list[str]:
        env = {"GITHUB_EVENT_NAME": event, "GITHUB_SHA": sha or self.git("rev-parse", "HEAD")}
        with patch.dict(os.environ, env):
            return ci_fast_scope.scope(CRATES, self.root)[0]

    def test_a_change_selects_the_crate_and_its_dependents_only(self):
        self.make_merge("crates/engine/src/lib.rs")
        self.assertEqual(self.affected(), ["engine", "server"])

    def test_unrelated_and_safe_changes_select_nothing(self):
        self.make_merge("crates/leaf/src/lib.rs", "notes/a.md")
        self.assertEqual(self.affected(), [])

    def test_everything_runs_off_pull_requests(self):
        self.make_merge("crates/leaf/src/lib.rs")
        for event in ("push", "merge_group", "workflow_dispatch", ""):
            with self.subTest(event):
                self.assertEqual(self.affected(event), CRATES)

    def test_shared_and_unowned_paths_run_everything(self):
        for path in (".github/workflows/x.yml", "scripts/x.py", "Cargo.lock", "unowned/file"):
            with self.subTest(path):
                self.setUp()
                self.make_merge("crates/leaf/src/lib.rs", path)
                self.assertEqual(self.affected(), CRATES)

    def test_an_empty_diff_runs_everything(self):
        self.make_merge()
        self.assertEqual(self.affected(), CRATES)

    def test_an_unexpected_checkout_or_error_runs_everything(self):
        self.make_merge("crates/leaf/src/lib.rs")
        self.assertEqual(self.affected(sha="0" * 40), CRATES)
        with patch.object(ci_select, "load_metadata", side_effect=ci_select.SelectorError("x")):
            self.assertEqual(self.affected(), CRATES)
        self.git("checkout", "-q", "pr")
        self.assertEqual(self.affected(), CRATES)

    def test_a_crate_that_does_not_exist_is_an_error(self):
        self.make_merge("crates/leaf/src/lib.rs")
        env = {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_SHA": self.git("rev-parse", "HEAD")}
        with patch.dict(os.environ, env), self.assertRaises(SystemExit):
            ci_fast_scope.scope(["renamed"], self.root)

    def test_outputs(self):
        for affected, want in (
            (["core", "engine"], ["affected=core engine", "any=true",
                                  "filterset=package(=core) + package(=engine)"]),
            ([], ["affected=", "any=false", "filterset="]),
        ):
            out = self.root / "output"
            out.write_text("")
            with patch.dict(os.environ, {"GITHUB_OUTPUT": str(out)}), \
                    patch.object(ci_fast_scope, "scope", return_value=(affected, "")), \
                    contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(ci_fast_scope.main(["-p", "core", "-p", "engine"]), 0)
            self.assertEqual(out.read_text().splitlines(), want)


class Wiring(unittest.TestCase):
    def setUp(self):
        self.workflow = yaml.safe_load(WORKFLOW.read_text())
        self.jobs = self.workflow["jobs"]
        self.core = [c for c in self.workflow["env"]["CORE_CRATES"].split() if c != "-p"]

    def test_the_aggregator_is_outside_every_concurrency_group(self):
        """Inside one, a superseded run blocks its replacement until it gets a runner."""
        self.assertNotIn("concurrency", self.workflow)
        self.assertNotIn("concurrency", self.jobs["ci-fast"])

    def test_a_new_push_replaces_every_other_job(self):
        suffixes = set()
        for name, job in self.jobs.items():
            if name == "ci-fast":
                continue
            with self.subTest(name):
                group = job["concurrency"]["group"].replace("-${{ matrix.backing }}", "")
                self.assertTrue(group.startswith(f"ci-fast-{name}-${{{{"), group)
                suffixes.add(group.removeprefix(f"ci-fast-{name}-"))
                self.assertEqual(job["concurrency"]["cancel-in-progress"],
                                 "${{ github.event_name == 'pull_request' }}")
        self.assertEqual(len(suffixes), 1)

    def test_every_condition_reads_a_scope_step_that_names_the_crate(self):
        """A misspelt id or crate would make a condition false forever."""
        checked = 0
        for name, job in self.jobs.items():
            named = {}
            for step in job["steps"]:
                run = str(step.get("run", ""))
                if "ci_fast_scope.py" in run:
                    self.assertNotIn("if", step)
                    crates = run.split("ci_fast_scope.py", 1)[1].split()
                    named[step["id"]] = {c for arg in crates if arg != "-p" for c in
                                         (self.core if arg == "$CORE_CRATES" else [arg])}
                    self.assertEqual(job["steps"][0]["with"]["fetch-depth"], 2, name)
                condition = str(step.get("if", ""))
                for step_id, output in re.findall(r"steps\.(\w+)\.outputs\.(any|affected)\b", condition):
                    checked += 1
                    self.assertIn(step_id, named, (name, step["name"]))
                    if output == "affected":
                        crate = re.search(r"\), ' (\S+) '\)$", condition)
                        self.assertIsNotNone(crate, condition)
                        self.assertIn(crate[1], named[step_id], (name, step["name"]))
                    else:
                        self.assertRegex(condition, r"^steps\.\w+\.outputs\.any == 'true'$")
        self.assertGreater(checked, 10)

    def test_marking_a_draft_ready_does_not_repeat_the_run(self):
        trigger = self.workflow.get("on", self.workflow.get(True))
        self.assertEqual(trigger["pull_request"]["types"], ["opened", "synchronize", "reopened"])


if __name__ == "__main__":
    unittest.main()
