"""Exercise the same committed blobs and comparisons as ci-fast."""
from contextlib import chdir
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import source_lines as gate

ROOT = Path(__file__).resolve().parents[2]


class SourceLines(unittest.TestCase):
    def git(self, *args):
        return subprocess.check_output(["git", *args]).decode().strip()

    def setUp(self):
        self.enterContext(chdir(self.enterContext(tempfile.TemporaryDirectory())))
        self.git("init", "-q")
        self.git("config", "user.name", "Fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "core.autocrlf", "false")
        self.git("config", "commit.gpgsign", "false")

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-qm", "fixture", "--allow-empty")
        return self.git("rev-parse", "HEAD")

    def test_boundary_and_newlines(self):
        base = self.commit()
        for ext in ("rs", "py", "pyi", "pyw", "ts", "tsx", "d.ts", "mts", "d.cts"):
            Path("new." + ext).write_bytes(b"x\r\n" * 1499 + b"x")
        Path("ok.ts").write_bytes(b"\n" * 1499)
        Path("notes.md").write_bytes(b"\n" * 1500)
        self.commit()
        errors = gate.check(base)
        self.assertEqual(len(errors), 9)
        for error in errors:
            self.assertIn("0 -> 1500 lines, maximum 1499", error)
            self.assertIn("Extract", error)
        self.assertEqual([gate.count(b) for b in (b"", b"x", b"x\n", b"x\ry", b"\r\n")],
                         [0, 1, 1, 2, 1])

    def test_latest_base_wins_even_after_shrinking_below_limit(self):
        path = Path("module.rs")
        path.write_bytes(b"x\n" * 1700)
        initial = self.commit()
        self.assertEqual(gate.snapshot(initial)["files"], {"module.rs": 1700})
        for size in (1500, 1499):
            path.write_bytes(b"x\n" * size)
            base = self.commit()
            self.assertFalse(gate.check(initial))
            path.write_bytes(b"y\n" * size)
            self.commit()
            self.assertFalse(gate.check(base))
            path.write_bytes(b"x\n" * (size + 1))
            self.commit()
            self.assertTrue(gate.check(base))
            self.assertFalse(gate.check(initial))

    def test_moves_copies_and_deletions(self):
        original = Path("before.rs")
        data = b"line\n" * 1600
        original.write_bytes(data)
        base = self.commit()
        moved = original.rename("after\nname.rs")
        moved.write_bytes(data + b"line\n")
        self.commit()
        self.assertIn("1600 -> 1601", gate.check(base)[0])
        moved.write_bytes(data)
        renamed = self.commit()
        self.assertFalse(gate.check(base))
        Path("copy.rs").write_bytes(data)
        self.commit()
        self.assertIn("maximum 1499", gate.check(renamed)[0])
        moved.rename("after.txt")
        Path("copy.rs").rename("copy.txt")
        removed = self.commit()
        self.assertFalse(gate.check(renamed))
        Path("after.txt").rename("again.ts")
        self.commit()
        self.assertTrue(gate.check(removed))

    def test_invalid_sources(self):
        base = self.commit()
        Path("binary.py").write_bytes(b"ok\0")
        Path("bad.ts").write_bytes(b"\xff")
        Path("link.rs").symlink_to("bad.ts")
        self.commit()
        errors = gate.check(base)
        self.assertEqual(len(errors), 3)
        for path in ("binary.py", "bad.ts", "link.rs"):
            self.assertTrue(any(path in error for error in errors))

    def test_batch_uses_event_base_and_rerun_uses_refreshed_merge(self):
        base = self.commit()
        Path("early.ts").write_bytes(b"x\n" * 1500)
        early = self.commit()
        head = self.commit()
        with patch.dict(os.environ, GITHUB_EVENT_NAME="merge_group", GROUP_BASE=base,
                        GITHUB_SHA=head):
            self.assertFalse(gate.check(early))
            self.assertTrue(gate.check(gate.base_commit()))
            with patch.dict(os.environ, GROUP_BASE=""):
                with self.assertRaises(ValueError):
                    gate.base_commit()
        merge = self.git("commit-tree", "HEAD^{tree}", "-p", base, "-p", early, "-m", "merge")
        self.git("checkout", "-q", "--detach", merge)
        with patch.dict(os.environ, GITHUB_EVENT_NAME="pull_request", GITHUB_SHA=head,
                        REFRESHED_MERGE=merge):
            self.assertEqual(gate.base_commit(), base)
            with patch.dict(os.environ, REFRESHED_MERGE=""):
                with self.assertRaises(gate.side_checks.Unreadable):
                    gate.base_commit()

    def test_workflow(self):
        text = (ROOT / ".github/workflows/ci-fast.yml").read_text()
        step = text.split("      - name: Check source file line limits\n", 1)[1].split("\n      - ", 1)[0]
        self.assertNotIn("if:", step)
        self.assertNotIn("continue-on-error", step)
        self.assertIn("github.event.merge_group.base_sha", step)
        self.assertIn("steps.refresh.outputs.merge", step)
        self.assertIn("          python3 scripts/tests/test_source_lines.py\n", step)
        self.assertIn("          python3 scripts/source_lines.py\n", step)


if __name__ == "__main__":
    unittest.main()
