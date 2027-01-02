"""Offline selector and launch checks for changed-line mutation advice."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import mutants_diff as advice  # noqa: E402

CORE = "crates/sparq-core/src/a.rs"
ENGINE = "crates/sparq-engine/src/expr/b.rs"
PATCH = "@@ -2,4 +1,0 @@\n@@ -9 +6,2 @@ fn f()\n-old\n+one\n+two\n"


def mutant(start, end, path=CORE):
    return {"file": path, "package": path.split("/")[1],
            "span": {"start": {"line": start, "column": 1}, "end": {"line": end}}}


class Selection(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.dict(os.environ, PR_BASE="base", PR_HEAD="tip"))
        self.paths = [CORE, ENGINE, "crates/sparq-core/tests/a.rs", "other.rs",
                      "crates/sparq-core/src/*.rs", "crates/sparq-cli/src/a.rs"]
        self.diff = self.enterContext(patch.object(advice.ci_fast_scope, "_diff",
                                                   return_value=("base", self.paths)))
        self.git = self.enterContext(patch.object(advice, "git"))

    def test_only_added_lines_in_both_packages(self):
        self.git.side_effect = ["tip", "", "", "\0".join(self.paths), PATCH, PATCH]
        self.assertEqual(advice.changes(), ({CORE: [range(6, 8)], ENGINE: [range(6, 8)]}, PATCH * 2))

    def test_rename_excludes_new_files_and_deletion_hunks_are_empty(self):
        self.git.side_effect = ["tip", "", "old.rs\0", CORE + "\0", "@@ -3 +2,0 @@\n-x\n"]
        self.assertEqual(advice.changes(), ({}, ""))
        self.assertIn("--diff-filter=M", self.git.call_args_list[3].args)

    def test_blank_or_unrelated(self):
        for paths in ("", "other.rs\0"):
            self.git.side_effect = ["tip", "", "", paths]
            self.assertEqual(advice.changes(), ({}, ""))

    def test_uncertain_input_never_launches(self):
        with patch.object(advice, "run") as run, patch.object(sys, "argv", ["test", "--run"]):
            for answers in (["wrong"], ["tip", "dirty"], ["tip", "", OSError()]):
                self.git.side_effect = answers
                with self.assertRaises((OSError, ValueError)):
                    advice.main()
            self.diff.side_effect = advice.SelectorError("missing parent")
            with self.assertRaises(advice.SelectorError):
                advice.main()
            run.assert_not_called()

    def test_function_overlap_and_unchanged_siblings(self):
        rows = [mutant(1, 9), mutant(6, 6), mutant(6, 8), mutant(7, 7), mutant(7, 7, ENGINE)]
        self.assertEqual(advice.sample(rows, {CORE: [range(6, 8)]}), [rows[3]])

    def test_whole_groups_within_budget(self):
        rows = [mutant(6, 6)] * 3 + [mutant(7, 7)] * 2
        self.assertEqual(advice.sample(rows, {CORE: [range(6, 8)]}), rows[:3])

    def test_only_the_baseline_test_executables_own_dependencies_count(self):
        folder = Path(self.enterContext(tempfile.TemporaryDirectory()))
        disabled = "crates/sparq-core/src/eliasfano.rs"
        enabled = "crates/sparq-core/src/hex.rs"
        root = "crates/sparq-core/src/lib.rs"
        for name, path in (("sparq_core-current", enabled), ("sparq_core-stale", disabled)):
            dep = folder / (name + ".d")
            dep.write_text(f"{dep}: {root} {path}\n", encoding="utf-8")
        self.assertIsNone(advice.inputs(folder / "sparq_core-missing", root))
        self.assertIsNone(advice.inputs(folder / "sparq_core-current", "wrong-root"))
        artifact = {"reason": "compiler-artifact", "profile": {"test": True},
                    "target": {"name": "sparq_core", "kind": ["lib"],
                               "src_path": str(Path.cwd() / root)},
                    "executable": str(folder / "sparq_core-current")}
        output = json.dumps(artifact) + '\n{"reason":"build-finished","success":true}\ntest output'
        lines = {enabled: [range(10, 11)], disabled: [range(101, 102)]}
        rows = [mutant(101, 101, disabled), mutant(10, 10, enabled)]
        with patch.object(subprocess, "check_output", return_value=output) as cargo, \
                patch.object(advice, "note") as note:
            evidence = advice.baseline(["sparq-core"])
            selected = advice.sample(rows, advice.compiled(lines, evidence))
            self.assertEqual(selected, rows[1:])
            self.assertIn(disabled, note.call_args.args[0])
            cargo.assert_called_once_with(["cargo", "test", "--locked", "--lib",
                                           "--message-format=json", "-p", "sparq-core"], text=True)

    def test_missing_evidence_never_reports_survivors(self):
        with patch.object(advice, "listing", return_value=[mutant(6, 6)]), \
                patch.object(advice, "baseline", return_value={}), \
                patch.object(subprocess, "run") as launch, patch.object(advice, "note") as note, \
                patch.dict(os.environ, RUNNER_TEMP="/tmp"):
            advice.run({CORE: [range(6, 8)]}, PATCH)
            self.assertIn("Unconfirmed", note.call_args_list[0].args[0])
            launch.assert_not_called()

    def test_failed_baseline_stops_before_mutation(self):
        with patch.object(advice, "listing", return_value=[mutant(6, 6)]), \
                patch.object(subprocess, "check_output", side_effect=subprocess.CalledProcessError(1, "cargo")), \
                patch.object(subprocess, "run") as launch, patch.object(advice, "note"), \
                patch.dict(os.environ, RUNNER_TEMP="/tmp"):
            with self.assertRaises(subprocess.CalledProcessError):
                advice.run({CORE: [range(6, 8)]}, PATCH)
            launch.assert_not_called()

    def test_empty_and_changed_inventories_never_test(self):
        self.enterContext(patch.object(advice, "baseline", return_value={"sparq-core": {CORE}}))
        with patch.object(advice, "listing") as listing, patch.object(subprocess, "run") as launch, \
                patch.object(advice, "note"), patch.dict(os.environ, RUNNER_TEMP="/tmp"):
            advice.run({}, "")
            listing.assert_not_called()
            listing.side_effect = [[], [mutant(6, 6)], [mutant(1, 9)]]
            advice.run({CORE: [range(6, 8)]}, PATCH)
            with self.assertRaises(ValueError):
                advice.run({CORE: [range(6, 8)]}, PATCH)
            cmd = listing.call_args.args[0]
            for arg in ("--in-diff", "--file", CORE, "-p", "sparq-core", "--re", "--lib"):
                self.assertIn(arg, cmd)
            launch.assert_not_called()


if __name__ == "__main__":
    unittest.main()
