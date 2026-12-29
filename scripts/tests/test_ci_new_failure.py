#!/usr/bin/env python3
"""ci-fast's lock and count steps, run as written on a real two-parent merge.

Only `python3` is a stand-in: it records its arguments, prints the faults that the tree's file
`broken` lists after its first line, and exits with the code on that line.
"""
import contextlib
import importlib.util
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()

REPO = Path(__file__).resolve().parents[2]
STEPS = {s.get("name"): s for s in yaml.safe_load(
    (REPO / ".github/workflows/ci-fast.yml").read_text())["jobs"]["ci-fast"]["steps"]}
LOCKS = "Every Cargo.lock fits its manifests"
COUNTS = "The recorded counts match their sources"
#: The checks of each step. docs-quality.yml leaves those of COUNTS to it on a pull request, and
#: test_pr_trigger_policy.py compares its list with this one.
COMMANDS = {LOCKS: ["scripts/rust-dependency-graphs.py locks"], COUNTS: [
    "scripts/verify-paper-evidence.py --strict", "scripts/coverage-gate.py --check-tracked",
    "scripts/coverage-presence.py --check", "scripts/check-inference-report-drift.py",
    "scripts/check-feature-test-execution.py --check", "scripts/ci_audit_inputs.py --map-only",
    "scripts/publish-strip.py --check-tree"]}
FAKE = """#!/bin/sh
echo "RAN $*"
[ -e broken ] || exit 0
[ -z "$ONLY" ] || [ "$ONLY" = "$1" ] || exit 0
sed 1d broken >&2
exit "$(head -n1 broken)"
"""
A, B = "::error file=a::stale", "  - b counts 2, not 1"


class Steps(unittest.TestCase):
    def run_step(self, name, change, base=None, head=None, only=""):
        """The step on a merge that changes the paths in `change`; `base` and `head` are the
        check's exit code and faults on each side (None: it passes). With `change` None the
        repository has only a root commit, so there is no base."""
        with tempfile.TemporaryDirectory() as temp:
            root, tools = Path(temp, "repo"), Path(temp, "bin")
            (root / "scripts").mkdir(parents=True)
            tools.mkdir()
            (tools / "python3").write_text(FAKE)
            (tools / "python3").chmod(0o755)
            shutil.copy(REPO / "scripts/ci-new-failure.sh", root / "scripts")

            def git(*args):
                subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.org", *args],
                               cwd=root, check=True, capture_output=True)

            def commit(message, broken):
                (root / "broken").unlink(missing_ok=True)
                if broken is not None:
                    code, *faults = broken
                    (root / "broken").write_text("\n".join([str(code), *faults, ""]))
                git("add", "-A")
                git("commit", "--allow-empty", "-qm", message)
            git("init", "-qb", "main")
            (root / "old").mkdir()
            (root / "old/Cargo.toml").write_text("a manifest\n" * 20)
            commit("base", head if change is None else base)
            git("checkout", "-qb", "topic")
            for path in change or ():
                if path == "rename":
                    git("mv", "old/Cargo.toml", "old/Cargo.toml.bak")
                    continue
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                with (root / path).open("a") as file:
                    file.write("\n# changed\n")
            if change is not None:
                commit("topic", head)
                git("checkout", "-q", "main")
                git("merge", "-q", "--no-ff", "-m", "merge", "topic")
            Path(temp, "tmp").mkdir()
            done = subprocess.run(["bash", "-e", "-c", STEPS[name]["run"]], cwd=root, text=True,
                                  capture_output=True,
                                  env={**os.environ, "PATH": f"{tools}:{os.environ['PATH']}",
                                       "TMPDIR": str(Path(temp, "tmp")), "ONLY": only})
            self.assertEqual(list(Path(temp, "tmp").iterdir()), [], "left a folder behind")
            self.assertEqual(len(list((root / ".git").glob("worktrees/*"))), 0, "left a worktree behind")
            return done.returncode, done.stdout

    def test_neither_step_has_a_condition_or_is_swallowed(self):
        for name in COMMANDS:
            self.assertEqual(set(STEPS[name]), {"name", "run"})

    def test_the_locks_are_checked_when_a_manifest_a_lock_or_the_check_changes(self):
        for change, checked in [(["crates/a/Cargo.toml"], True), (["proof-methods/Cargo.lock"], True),
                                (["Cargo.toml"], True), (["docs/a.md", "crates/a/Cargo.toml"], True),
                                (["rename"], True), (["scripts/rust-dependency-graphs.py"], True),
                                (["scripts/ci-new-failure.sh"], True),
                                (["docs/a.md"], False), (["docs/Cargo.toml.md"], False)]:
            with self.subTest(change=change):
                rc, out = self.run_step(LOCKS, change)
                self.assertEqual((rc, f"RAN {COMMANDS[LOCKS][0]}" in out), (0, checked), out)

    def test_the_counts_are_always_checked(self):
        rc, out = self.run_step(COUNTS, ["docs/a.md"])
        ran = [line.removeprefix("RAN ") for line in out.splitlines() if line.startswith("RAN ")]
        self.assertEqual((rc, ran), (0, COMMANDS[COUNTS]))

    def test_one_stale_record_neither_hides_the_next_nor_is_hidden(self):
        """Only the check named in FAKE's `only` fails."""
        for check in COMMANDS[COUNTS]:
            with self.subTest(check):
                rc, out = self.run_step(COUNTS, ["docs/a.md"], head=(1, A), only=check.split()[0])
                self.assertEqual(rc, 1, out)
                for other in COMMANDS[COUNTS]:
                    self.assertIn(f"RAN {other}\n", out)

    def test_only_faults_that_the_base_already_has_are_let_through(self):
        for name, checks in COMMANDS.items():
            for base, head, red in [
                    (None, (1, A), True), ((1, A), None, False), ((1, A), (1, A), False),
                    ((1, A, B), (1, B), False), ((1, A), (1, A, B), True), ((1, A), (1, B), True),
                    ((1, A), (1,), True), ((1,), (1,), True), ((1,), (1, A), True),
                    ((2, A), (1, A), True), ((1, A), (2, A), True), ((2, A), (2, A), True)]:
                with self.subTest(step=name, base=base, head=head):
                    rc, out = self.run_step(name, ["crates/a/Cargo.toml"], base, head,
                                            only=checks[-1].split()[0])
                    self.assertEqual(rc, (head[0] if name == LOCKS else 1) if red else 0, out)
                    self.assertEqual("::warning::" in out, bool(base and head and not red))
                    # The base's faults are shown, but not as errors of this change.
                    self.assertEqual(out.count("\n" + A), (head or ()).count(A), out)

    def test_a_fault_is_printed_as_a_line_of_its_own(self):
        """The wrapper compares lines. (The suites of the other checks cover theirs.)"""
        for script, result in (("check-inference-report-drift", ["one", "two"]),
                               ("check-feature-test-execution",
                                (False, ["UNMAPPED: one\n  - UNMAPPED: two\n    Fix: x"]))):
            spec = importlib.util.spec_from_file_location(script.replace("-", "_"),
                                                          REPO / "scripts" / f"{script}.py")
            module = importlib.util.module_from_spec(spec)
            sys.modules[spec.name] = module
            spec.loader.exec_module(module)
            out = io.StringIO()
            with self.subTest(script), mock.patch.object(module, "check", lambda *_a: result), \
                    mock.patch.object(sys, "argv", [script, "--check"][:1 + ("feature" in script)]), \
                    contextlib.redirect_stdout(out):
                self.assertEqual(module.main(), 1)
                faults = [line for line in out.getvalue().splitlines() if line.startswith("  - ")]
                self.assertEqual([f.split()[-1] for f in faults], ["one", "two"])

    def test_the_test_floors_name_each_crate_on_a_line_of_its_own(self):
        sys.path.insert(0, str(REPO / "scripts"))
        self.addCleanup(sys.path.remove, str(REPO / "scripts"))
        spec = importlib.util.spec_from_file_location("presence", REPO / "scripts/coverage-presence.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        crate = {"tests": 1, "integration_dir": False}
        with tempfile.TemporaryDirectory() as temp, contextlib.redirect_stdout(io.StringIO()) as out, \
                mock.patch.object(module, "scan", lambda: dict.fromkeys(("a", "b", "c", "d"), crate)):
            floors = Path(temp, "floors.json")
            floors.write_text('{"crates": {"a": {"min_tests": 2}, "b": {"had_integration_dir": true}}}')
            self.assertEqual(module.check(str(floors)), 1)
        lines = out.getvalue().splitlines()
        self.assertEqual([line[:5] for line in lines if line.startswith("  - ")], ["  - a", "  - b"])
        self.assertEqual(len([line for line in lines if line.startswith("::error::no ")]), 2, lines)

    def test_without_a_base_the_check_runs_and_its_result_stands(self):
        for name, checks in COMMANDS.items():
            for head in (None, (1, A)):
                with self.subTest(step=name, head=head):
                    rc, out = self.run_step(name, None, head=head)
                    self.assertEqual(rc, head[0] if head else 0, out)
                    for check in checks:
                        self.assertIn(f"RAN {check}\n", out)


if __name__ == "__main__":
    unittest.main()
