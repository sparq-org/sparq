"""Package selection, diagnostic identity and tool contracts."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import package_lints as lint  # noqa: E402


class Packages(unittest.TestCase):
    files = ["Cargo.toml", "crates/sparq-core/Cargo.toml", "crates/sparq-vc/Cargo.toml",
             "crates/sparq-vc/vercel/Cargo.toml", "bench/ac/live/Cargo.toml",
             "package.json", "root.mjs", "js/package.json", "js/a.ts",
             "js/zk-query/package.json", "js/zk-query/index.d.ts",
             "gui/app/package.json", "gui/app/src/page.tsx",
             "crates/sparq-lws-core/tests/fixtures/crdt-interop/package.json",
             "crates/sparq-lws-core/tests/fixtures/crdt-interop/setup.cjs",
             "scripts/test.py", "scripts/tests/a.py", "bench/ac/tool.py"]

    def plan(self, *paths):
        return lint.select(self.files, set(paths), [
            {"pattern": "shared.txt", "readers": ["sparq-core"]},
            {"pattern": "shared.txt", "safe": True},
        ])

    def test_isolation(self):
        for item in self.files:
            if Path(item).suffix in lint.JS:
                self.assertEqual(self.plan(item)["js"], [item])
        self.assertEqual(self.plan("scripts/other.py")["py"], self.files[-3:-1])
        self.assertFalse(any(self.plan("README.md").values()))

    def test_shared(self):
        self.assertEqual(len(self.plan("package-lock.json")["js"]), 5)
        self.assertEqual(len(self.plan("js/tsconfig.json")["js"]), 2)
        self.assertEqual(len(self.plan("ruff.toml")["py"]), 3)
        self.assertEqual(len(self.plan("Cargo.toml")["rust"]), 5)
        self.assertEqual(self.plan("shared.txt")["rust"], [self.files[1]])
        self.assertEqual(self.plan("bench/ac/live/src/main.rs")["rust"], [self.files[4]])
        self.assertIn(self.files[3], self.plan("crates/sparq-vc/vercel/lib.rs")["rust"])

    def test_move_and_deletion(self):
        self.assertEqual(set(self.plan("js/gone.js", "added.cjs")["js"]), {"js/a.ts", "root.mjs"})

    def test_group(self):
        base, head = "a" * 40, "b" * 40
        with patch.dict(lint.os.environ, GITHUB_EVENT_NAME="merge_group",
                        GROUP_BASE=base, GITHUB_SHA=head), patch.object(
                            lint.side_checks, "git", side_effect=[head, "", "old.py\0new.py\0"]) as git:
            self.assertEqual(lint.changes(), {"old.py", "new.py"})
            self.assertIn(base, git.call_args.args)

    def test_shallow_group_fetches_only_missing_base_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp, "fixture")
            clone = Path(tmp, "checkout")

            def git(*args, cwd=source):
                return subprocess.check_output(["git", *args], cwd=cwd, text=True).strip()

            git("init", "-q", str(source), cwd=tmp)
            for i in range(4):
                (source / f"{i}.py").write_text("pass\n")
                git("add", f"{i}.py")
                git("-c", "user.name=fixture", "-c", "user.email=fixture@example.org",
                    "commit", "-qm", "fixture")
            base, head = git("rev-parse", "HEAD~2"), git("rev-parse", "HEAD")
            git("clone", "-q", "--depth=2", source.as_uri(), str(clone))
            self.assertEqual(git("rev-list", "--count", "--all", cwd=clone), "2")
            original = lint.side_checks.git
            with patch.dict(lint.os.environ, GITHUB_EVENT_NAME="merge_group",
                            GROUP_BASE=base, GITHUB_SHA=head), patch.object(
                                lint.side_checks, "git", side_effect=lambda *a: original(*a, root=clone)) as calls:
                for _ in range(2):  # selection and execution
                    self.assertEqual(lint.changes(), {"2.py", "3.py"})
                self.assertEqual([c.args for c in calls.call_args_list if c.args[0] == "fetch"],
                                 [("fetch", "--no-tags", "--depth=1", "origin", base)])
                self.assertEqual(git("rev-list", "--count", base, cwd=clone), "1")

    def test_group_bad_sha_never_fetched(self):
        with patch.dict(lint.os.environ, GITHUB_EVENT_NAME="merge_group",
                        GROUP_BASE="main", GITHUB_SHA="a" * 40), patch.object(lint.side_checks, "git") as git:
            with self.assertRaises(ValueError):
                lint.changes()
            git.assert_not_called()

    def test_counted_location(self):
        old = ["x", "F401", 1, 1, "unused x"]
        with patch.object(Path, "read_text", return_value="import x"):
            before, _ = lint.compare([old], {})
        with patch.object(Path, "read_text", return_value="\nimport x\nimport y"):
            moved = ["x", "F401", 2, 1, "unused x"]
            self.assertFalse(lint.compare([moved], before)[1])
            self.assertEqual(len(lint.compare([moved, moved], before)[1]), 1)
            self.assertTrue(lint.compare([["x", "F401", 3, 1, "unused y"]], before)[1])
        self.assertTrue(lint.compare([["a", "unused-dependency", 0, 0, "new"]],
                                     {"a": {"unused-dependency old": 1}})[1])

    def test_import_identity(self):
        old = lint.key("F401", "unused pkg.a", "from pkg import a")
        self.assertEqual(old, lint.key("F401", "unused pkg.a", "from pkg import a, b"))
        self.assertNotEqual(old, lint.key("F401", "unused pkg.b", "from pkg import a, b"))

    def test_fail_closed(self):
        with patch.object(lint, "command", return_value=(1, "[]")):
            with self.assertRaises(ValueError):
                list(lint.findings(dict(rust=[], py=["x"], js=[]), []))
        with patch.object(lint, "check_members"), patch.object(lint, "command", return_value=(0, "")):
            with self.assertRaises(ValueError):
                list(lint.findings(dict(rust=["Cargo.toml"], py=[], js=[]), []))


if __name__ == "__main__":
    unittest.main()
