#!/usr/bin/env python3
"""ci-fast's lock and count steps, run as written on a real two-parent merge.

Only `python3` is a stand-in: it records its arguments and fails where the tree says so.
"""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import yaml

REPO = Path(__file__).resolve().parents[2]
STEPS = {s.get("name"): s for s in yaml.safe_load(
    (REPO / ".github/workflows/ci-fast.yml").read_text())["jobs"]["ci-fast"]["steps"]}
LOCKS = "Every Cargo.lock fits its manifests"
COUNTS = "The recorded counts match their sources"
COMMAND = {LOCKS: "scripts/rust-dependency-graphs.py locks", COUNTS: "scripts/verify-paper-evidence.py"}
FAKE = '#!/bin/sh\necho "RAN $*"\n[ ! -e broken ] || exit "$(cat broken)"\n'


class Steps(unittest.TestCase):
    def run_step(self, name, change, base=None, head=None):
        """The step on a merge that changes the paths in `change`; `base` and `head` are the
        check's exit codes on each side (None: it passes)."""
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
                    (root / "broken").write_text(str(broken))
                git("add", "-A")
                git("commit", "--allow-empty", "-qm", message)
            git("init", "-qb", "main")
            (root / "old").mkdir()
            (root / "old/Cargo.toml").write_text("a manifest\n" * 20)
            commit("base", base)
            git("checkout", "-qb", "topic")
            for path in change:
                if path == "rename":
                    git("mv", "old/Cargo.toml", "old/Cargo.toml.bak")
                    continue
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                with (root / path).open("a") as file:
                    file.write("\n# changed\n")
            commit("topic", head)
            git("checkout", "-q", "main")
            git("merge", "-q", "--no-ff", "-m", "merge", "topic")
            done = subprocess.run(["bash", "-e", "-c", STEPS[name]["run"]], cwd=root, text=True,
                                  capture_output=True,
                                  env={**os.environ, "PATH": f"{tools}:{os.environ['PATH']}"})
            return done.returncode, done.stdout

    def test_neither_step_has_a_condition_or_is_swallowed(self):
        for name in COMMAND:
            self.assertEqual(set(STEPS[name]), {"name", "run"})

    def test_the_locks_are_checked_when_a_manifest_a_lock_or_the_check_changes(self):
        for change, checked in [(["crates/a/Cargo.toml"], True), (["proof-methods/Cargo.lock"], True),
                                (["Cargo.toml"], True), (["docs/a.md", "crates/a/Cargo.toml"], True),
                                (["rename"], True), (["scripts/rust-dependency-graphs.py"], True),
                                (["scripts/ci-new-failure.sh"], True),
                                (["docs/a.md"], False), (["docs/Cargo.toml.md"], False)]:
            with self.subTest(change=change):
                rc, out = self.run_step(LOCKS, change)
                self.assertEqual((rc, f"RAN {COMMAND[LOCKS]}" in out), (0, checked), out)

    def test_the_counts_are_always_checked(self):
        rc, out = self.run_step(COUNTS, ["docs/a.md"])
        self.assertEqual((rc, f"RAN {COMMAND[COUNTS]}" in out), (0, True))

    def test_only_a_failure_that_the_base_already_has_is_let_through(self):
        for name in COMMAND:
            for base, head, red in [(None, 1, True), (1, None, False), (1, 1, False),
                                    (2, 1, True), (1, 2, True), (2, 2, True)]:
                with self.subTest(step=name, base=base, head=head):
                    rc, out = self.run_step(name, ["crates/a/Cargo.toml"], base, head)
                    self.assertEqual(rc != 0, red, out)
                    self.assertEqual("::warning::" in out, (base, head) == (1, 1))


if __name__ == "__main__":
    unittest.main()
