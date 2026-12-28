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
    """core <- engine <- server, a crate nothing depends on, and a vendored crate that
    only a registry crate depends on, so its dependents here are not visible."""
    deps = {"core": [], "engine": ["core"], "server": ["engine"], "leaf": [], "shim": []}
    return {
        "workspace_root": str(root),
        "workspace_members": [name for name in deps if name != "shim"],
        "packages": [
            {"id": name, "name": name, "source": None,
             "manifest_path": f"{root}/{'vendor' if name == 'shim' else 'crates'}/{name}/Cargo.toml",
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

    def affected(self, event: str = "pull_request", sha: str | None = None, base: str = "main") -> list[str]:
        env = {"GITHUB_EVENT_NAME": event, "GITHUB_BASE_REF": base,
               "GITHUB_SHA": sha or self.git("rev-parse", "HEAD")}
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

    def test_a_stacked_pull_request_runs_everything(self):
        """Its green check would survive on the commit after retargeting to main."""
        self.make_merge("crates/leaf/src/lib.rs")
        for base in ("claude/parent", ""):
            with self.subTest(base):
                self.assertEqual(self.affected(base=base), CRATES)

    def test_shared_and_unowned_paths_run_everything(self):
        for path in (".github/workflows/x.yml", "scripts/x.py", "Cargo.lock", "unowned/file",
                     "crates/leaf/Cargo.toml", "vendor/shim/src/lib.rs"):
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
        env = {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_BASE_REF": "main",
               "GITHUB_SHA": self.git("rev-parse", "HEAD")}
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

    def test_every_gated_step_runs_exactly_when_its_crates_are_affected(self):
        """A misspelt id, output or crate would make a condition false forever."""
        gated = 0
        for name, job in self.jobs.items():
            named = {}
            for step in job["steps"]:
                run = str(step.get("run", ""))
                if "ci_fast_scope.py" in run:
                    self.assertNotIn("if", step)
                    named[step["id"]] = self.crates(run.split("ci_fast_scope.py", 1)[1])
                    self.assertEqual(job["steps"][0]["with"]["fetch-depth"], 2, name)
                    continue
                tested = self.crates(run) if re.search(r"cargo (clippy|nextest|test|run) ", run) else []
                condition = str(step.get("if", ""))
                with self.subTest(job=name, step=step.get("name")):
                    for step_id, output in re.findall(r"steps\.(\w+)\.outputs\.(\w+)", str(step)):
                        if step_id in named:
                            self.assertIn(output, ("affected", "any", "filterset"))
                    if any_of := re.fullmatch(
                            r"steps\.(\w+)\.outputs\.any == 'true'(?: && matrix\.\w+ [!=]= '\w+')*", condition):
                        gated += 1
                        scope = named[any_of[1]]
                        self.assertLessEqual(set(tested), set(scope))
                        if name != "lint" and tested:
                            self.assertEqual(tested, scope)
                    elif one := re.fullmatch(
                            r"contains\(format\(' \{0\} ', steps\.(\w+)\.outputs\.affected\), ' (\S+) '\)", condition):
                        gated += 1
                        self.assertIn(one[2], named[one[1]])
                        self.assertEqual(tested, [one[2]])
                    else:
                        self.assertEqual(tested, [], "tests crates without asking the scope")
        self.assertGreater(gated, 15)

    def crates(self, command: str) -> list[str]:
        """The crates a command line names, with $CORE_CRATES expanded."""
        words = re.split(r"\s", command.replace("$CORE_CRATES", self.workflow["env"]["CORE_CRATES"]))
        if "cargo" in words:
            return [crate for flag, crate in zip(words, words[1:]) if flag == "-p"]
        return [word for word in words if word and word != "-p"]

    def test_the_core_tests_run_the_affected_filterset(self):
        step = next(s for s in self.jobs["test"]["steps"] if s.get("name") == "Tests (nextest)")
        self.assertEqual(step["env"], {"AFFECTED": "${{ steps.core.outputs.filterset }}"})
        self.assertIn('-E "($AFFECTED) and ', step["run"])

    def test_exact_wasm_runs_native_node_and_browser_tests_when_affected(self):
        # wasm-pack selects its crate by working directory, without cargo's -p.
        job = self.jobs["test-exact-wasm"]
        self.assertNotIn("if", job)
        self.assertNotIn("continue-on-error", job)
        commands = [(s.get("working-directory"), line)
                    for s in job["steps"] if s.get("if") == "steps.scope.outputs.any == 'true'"
                    and not s.get("continue-on-error")
                    for line in s.get("run", "").splitlines()
                    if line.startswith(("cargo test ", "wasm-pack test ", "node tests/js/"))]
        self.assertEqual(commands, [
            (None, "cargo test --locked --release -p sparq-whir -p sparq-zk-exact-wasm"),
            ("crates/sparq-whir", "wasm-pack test --node --release"),
            ("crates/sparq-zk-exact-wasm", "wasm-pack test --node --release -- --locked -- --include-ignored"),
            ("crates/sparq-zk-exact-wasm", 'node tests/js/node.mjs "$RUNNER_TEMP"'),
            ("crates/sparq-zk-exact-wasm", 'node tests/js/browser.mjs "$RUNNER_TEMP"'),
        ])

    def test_the_scopes_cover_the_crates_this_check_has_always_tested(self):
        scopes = {name: [self.crates(s["run"].split("ci_fast_scope.py", 1)[1])
                         for s in job["steps"] if "ci_fast_scope.py" in str(s.get("run", ""))]
                  for name, job in self.jobs.items()}
        core = self.crates("$CORE_CRATES")
        self.assertEqual({name: found for name, found in scopes.items() if found}, {
            "lint": [[*core, "sparq-reason"]],
            "test": [core, ["sparq-merkle-suite"]],
            "test-exact": [["sparq-zk-exact"], ["sparq-zk-exact", "sparq-zk-query", "sparq-zkrdf"]],
            "test-exact-wasm": [["sparq-whir", "sparq-zk-exact-wasm"]],
            "test-exact-compact": [["sparq-zk-exact"]],
            "test-zkrdf": [["sparq-zkrdf"]],
            "test-backing": [["sparq-core"]],
            "test-reason": [["sparq-reason"]],
            "conformance": [["sparq-conformance"]],
        })

    def test_the_input_audit_gates_the_lint_job(self):
        step = next(s for s in self.jobs["lint"]["steps"] if "ci_audit_inputs.py" in str(s.get("run", "")))
        self.assertEqual((step["if"], step.get("continue-on-error")), ("!cancelled()", None))


if __name__ == "__main__":
    unittest.main()
