#!/usr/bin/env python3
"""scripts/merge/update_branch.py over real repositories, with a folder as the origin."""

from __future__ import annotations

import contextlib
import io
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/merge"))
import update_branch
from release_prepare import entries

LOG = """# Changelog

## [Unreleased]

## [0.2.0] - 2024-01-01

### Added

- one

### Fixed

- two
  on two lines

[Unreleased]: https://example.org/compare/v0.2.0...HEAD
"""
SUBHEADINGS = {"### Added", "### Changed", "### Deprecated", "### Removed", "### Fixed", "### Security"}


class Update(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.origin, self.repo = Path(tmp.name, "origin.git"), Path(tmp.name, "clone")
        subprocess.run(["git", "init", "-q", "--bare", "-b", "main", self.origin], check=True)
        subprocess.run(["git", "init", "-q", "-b", "main", self.repo], check=True)
        for key, value in (("user.name", "Test"), ("user.email", "test@invalid"), ("commit.gpgsign", "false")):
            self.git("config", key, value)
        self.git("remote", "add", "origin", self.origin)
        self.commit({"CHANGELOG.md": LOG, "a.txt": "1\n2\n3\n"})
        self.git("push", "-q", "origin", "main")

    def git(self, *args):
        return subprocess.run(["git", "-C", self.repo, *args], capture_output=True, text=True,
                              check=True).stdout.strip()

    def commit(self, files, message="change"):
        for name, text in files.items():
            path = self.repo / name
            path.parent.mkdir(exist_ok=True)
            path.write_text(text)
        self.git("add", "-A")
        self.git("commit", "-qm", message)
        return self.git("rev-parse", "HEAD")

    def branch(self, name, start="main"):
        self.git("checkout", "-qb", name, start)

    def squash(self, number, branch):
        """Merge a branch as GitHub does, and keep the head of its pull request."""
        self.git("push", "-q", "origin", f"{branch}:refs/pull/{number}/head")
        tree = self.git("merge-tree", "--write-tree", "main", branch)
        commit = self.git("commit-tree", tree, "-p", "main", "-m", f"{branch} (#{number})")
        self.git("update-ref", "refs/heads/main", commit)
        self.git("push", "-q", "origin", "main")

    def update(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            code = update_branch.main([str(self.repo)])
        self.out = out.getvalue()
        self.assertEqual(self.git("for-each-ref", update_branch.GRAFTS), "", "a replaced squash is left")
        return code

    def read(self, name):
        return (self.repo / name).read_text()

    def entry(self, text, after="- one\n"):
        return {"CHANGELOG.md": self.read("CHANGELOG.md").replace(after, after + text)}

    def test_entries_at_the_same_place_move_to_files_and_never_conflict_again(self):
        words = {"claude/first": "**Parser:** twice as fast for long documents (#1).",
                 "claude/second": "A guide for people who run their own server.",
                 "claude/third": "No more crash when the disk is full."}
        for name, what in words.items():
            self.branch(name, "main")
            self.commit(self.entry(f"- {what}\n  [a](docs/x.md) [b](https://b.org)\n"))
        self.squash(1, "claude/first")
        for number, name in ((2, "claude/second"), (3, "claude/third")):
            self.git("checkout", "-q", name)
            self.assertEqual(self.update(), 0, self.out)
            self.assertEqual(self.git("status", "--porcelain"), "")
            self.assertEqual(self.git("rev-parse", "HEAD^2"), self.git("rev-parse", "main"))
            self.assertEqual(self.read("CHANGELOG.md"), self.git("show", "main:CHANGELOG.md") + "\n")
            self.assertEqual(self.read(f"changelog/{name[7:]}.md"),
                             f"### Added\n\n- {words[name]}\n  [a](../docs/x.md) [b](https://b.org)\n")
        for number, name in ((2, "claude/second"), (3, "claude/third")):
            self.squash(number, name)  # Fails on a conflict.

    def test_a_branch_built_on_a_merged_pull_request(self):
        self.branch("below")
        self.commit({"new.rs": "a\nb\nc\n", "a.txt": "1\ntwo\n3\n", **self.entry("- below\n")})
        self.branch("above", "below")
        self.commit({"new.rs": "a\nB\nc\n", "a.txt": "1\ntwo!\n3\n", **self.entry("- above\n", "- below\n")})
        # The pull request below got one more commit, and main changed too, before it merged.
        self.git("checkout", "-q", "below")
        self.commit({"new.rs": "a\nb\nc\n\nlater\n"})
        self.branch("other", "main")
        self.commit({"b.txt": "other\n"})
        self.squash(1, "other")
        self.squash(2, "below")
        self.branch("last", "main")
        self.commit({"a.txt": "1\ntwo\n3\nlast\n"})
        self.squash(3, "last")
        self.git("checkout", "-q", "above")
        plain = subprocess.run(["git", "-C", self.repo, "merge-tree", "--write-tree", "HEAD", "main"],
                               capture_output=True, check=False)
        self.assertEqual(plain.returncode, 1, "a plain merge has the conflict that this is about")
        self.assertEqual(self.update(), 0, self.out)
        self.assertIn("below (#2)", self.out)
        self.assertEqual(self.read("new.rs"), "a\nB\nc\n\nlater\n")
        self.assertEqual(self.read("a.txt"), "1\ntwo!\n3\nlast\n")
        self.assertEqual(self.read("b.txt"), "other\n")
        self.assertEqual(self.read("changelog/above.md"), "### Added\n\n- above\n")
        self.squash(4, "above")

    def test_a_real_conflict_is_left_open_with_the_entry_already_moved(self):
        for name in ("first", "second"):
            self.branch(name, "main")
            self.commit({"a.txt": f"1\n{name}\n3\n", **self.entry(f"- {name}\n")})
        self.squash(1, "first")
        self.assertEqual(self.update(), 1)
        self.assertIn("  a.txt", self.out)
        self.assertIn("<<<<<<<", self.read("a.txt"))
        self.assertEqual(self.read("changelog/second.md"), "### Added\n\n- second\n")
        self.assertEqual(self.update(), 2, "a merge is open")
        self.commit({"a.txt": "1\nboth\n3\n"})
        self.assertEqual(self.git("rev-parse", "HEAD^2"), self.git("rev-parse", "main"))

    def test_other_changes_of_the_changelog_are_left_to_a_person(self):
        self.branch("below")
        self.commit(self.entry("- **A new thing** that does this and that (#1).\n"))
        self.branch("above", "below")
        self.commit({"CHANGELOG.md": self.read("CHANGELOG.md").replace("this and that", "this, that and more")})
        self.branch("fixes", "main")
        self.commit({"CHANGELOG.md": LOG.replace("- one\n", "- ONE\n")})
        self.squash(1, "below")
        for name in ("above", "fixes"):
            self.git("checkout", "-qf", name)
            before = self.git("rev-parse", "HEAD")
            code = self.update()
            self.assertFalse((self.repo / "changelog").exists())
            if code == 0:  # Git joined them, with the branch's own words.
                self.assertIn("this, that and more", self.read("CHANGELOG.md"))
                self.assertNotIn("this and that", self.read("CHANGELOG.md"))
            else:
                self.assertEqual((code, self.git("rev-parse", "HEAD")), (1, before))
                self.assertIn("  CHANGELOG.md", self.out)
                self.git("merge", "--abort")

    def test_a_heading_or_an_old_entry_that_the_branch_moved_is_not_lost(self):
        self.branch("other")
        self.commit({"b.txt": "other\n"})
        self.squash(1, "other")
        for name, old, new in (("heading", "### Added\n", "### Changed\n"),
                               ("order", "- two\n  on two lines\n", ""),
                               ("both", "### Added\n\n- one\n", "### Changed\n\n- one\n- new\n")):
            with self.subTest(name):
                self.branch(name, "main~1")
                text = LOG.replace(old, new)
                if not new:
                    text = text.replace("- one\n", "- one\n" + old)
                self.commit({"CHANGELOG.md": text})
                self.assertEqual(self.update(), 0, self.out)
                self.assertEqual(self.read("CHANGELOG.md"), text)
                self.assertFalse((self.repo / "changelog").exists())

    def test_a_first_entry_below_a_new_heading_moves(self):
        self.branch("topic")
        self.commit({"CHANGELOG.md": LOG.replace("## [Unreleased]\n", "## [Unreleased]\n\n### Fixed\n\n- new\n")})
        self.assertEqual(self.update(), 0, self.out)
        self.assertEqual((self.read("CHANGELOG.md"), self.read("changelog/topic.md")), (LOG, "### Fixed\n\n- new\n"))

    def test_the_file_of_the_entry_is_a_new_one_or_the_branchs_own(self):
        self.commit({"changelog/topic.md": "### Added\n\n- released\n", "changelog/gone.md": "### Added\n\n- old\n"})
        self.git("push", "-q", "origin", "main")
        self.branch("other")
        self.commit({"changelog/clash.md": "### Security\n\n" + "- the words of main are not like any others\n" * 3})
        self.git("rm", "-q", "changelog/gone.md")
        self.commit({})
        self.squash(1, "other")
        own = {"topic": {}, "clash": {"changelog/clash.md": "### Fixed\n\n- mine\n"},
               "gone": {"changelog/gone.md": "### Added\n\n- changed\n"},
               "own": {"changelog/own.md": "### Fixed\n\n- mine\n"}}
        for name, files in own.items():
            with self.subTest(name):
                self.git("checkout", "-qf", "-b", name, "main~1")
                self.commit({**files, **self.entry("- new\n")})
                clash = name in ("clash", "gone")
                self.assertEqual(self.update(), int(clash), self.out)
                if name == "own":
                    self.assertEqual(self.read("changelog/own.md"), "### Fixed\n\n- mine\n\n### Added\n\n- new\n")
                else:
                    self.assertEqual(self.read(f"changelog/{name}-2.md"), "### Added\n\n- new\n")
                    self.assertNotIn("- new", self.read(f"changelog/{name}.md"))
                self.assertEqual(self.git("diff", "--name-only", "--diff-filter=U"),
                                 f"changelog/{name}.md" if clash else "")
                if clash:
                    self.git("merge", "--abort")

    def test_new_crates_get_the_version_that_main_has_now(self):
        def package(name, version, more=""):
            return f'[[package]]\nname = "{name}"\nversion = "{version}"\n{more}\n'

        crate = '[package]\nname = "{}"\nversion.workspace = true\n'
        lock = "version = 4\n\n" + package("a", "0.2.0")
        workspace = '[workspace.package]\nversion = "0.2.0"\n'
        self.commit({"Cargo.toml": workspace, "Cargo.lock": lock, "a/Cargo.toml": crate.format("a")})
        self.git("push", "-q", "origin", "main")
        self.branch("topic")
        registry = package("c", "0.2.0", 'source = "registry"\n')
        uses = package("d", "0.2.0", 'dependencies = [\n "b 0.2.0",\n "c 0.2.0",\n]\n')
        self.commit({"Cargo.lock": lock + package("b", "0.2.0") + registry + uses,
                     "b/Cargo.toml": crate.format("b"),
                     "d/Cargo.toml": '[package]\nname = "d"\nversion = "0.2.0"\n'})
        self.branch("release", "main")
        self.commit({"Cargo.toml": workspace.replace("0.2.0", "0.2.1"), "Cargo.lock": lock.replace("0.2.0", "0.2.1")})
        self.squash(1, "release")
        self.git("checkout", "-q", "topic")
        self.assertEqual(self.update(), 0, self.out)
        self.assertEqual(self.read("Cargo.lock"),
                         lock.replace("0.2.0", "0.2.1") + package("b", "0.2.1") + registry
                         + uses.replace("b 0.2.0", "b 0.2.1"))
        self.assertIn("Cargo.lock", self.out)

    def test_without_a_conflict_the_entry_still_moves_once(self):
        self.branch("topic")
        self.commit(self.entry("- topic\n"))
        self.assertEqual(self.update(), 0, self.out)
        self.assertEqual((self.read("CHANGELOG.md"), self.read("changelog/topic.md")), (LOG, "### Added\n\n- topic\n"))
        head = self.git("rev-parse", "HEAD")
        self.assertEqual(self.update(), 0, self.out)
        self.assertEqual((self.out, self.git("rev-parse", "HEAD")), ("Nothing to do.\n", head))

    def test_it_refuses_main_and_changes_that_are_not_committed(self):
        self.assertEqual(self.update(), 2)
        self.assertIn("check out the branch", self.out)
        self.branch("topic")
        (self.repo / "a.txt").write_text("edited\n")
        self.assertEqual(self.update(), 2)
        self.assertEqual(self.read("a.txt"), "edited\n")


class Entries(unittest.TestCase):
    def test_every_file_has_entries_below_a_known_subheading(self):
        for path in sorted((ROOT / "changelog").iterdir()):
            with self.subTest(path=path.name):
                self.assertRegex(path.name, r"^(README|[a-z0-9][a-z0-9.-]*)\.md$")
                if path.name == "README.md":
                    continue
                found = entries(path.read_text().splitlines())
                self.assertTrue(any(text for _, text, _, _ in found), "it has no entry")
                self.assertLessEqual({heading for heading, _, _, _ in found}, SUBHEADINGS)
                self.assertFalse(re.findall(r"^#{1,2} ", path.read_text(), re.MULTILINE), "too high a heading")


if __name__ == "__main__":
    unittest.main()
