"""Hermetic tests for the shared baseline rules. Run with unittest or directly."""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parents[1]

with patch.object(sys, "path", [str(SCRIPTS), *sys.path]):
    from lib import ratchet


class RatchetTest(unittest.TestCase):
    def test_only_manifest_files_mark_crates(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "other").mkdir()
            (root / "crate").mkdir()
            (root / "crate/Cargo.toml").touch()
            self.assertEqual(ratchet.crates_on_disk(root), ["crate"])

    def test_strict_direction_and_equality(self):
        for direction, better, worse in [(ratchet.FLOOR, 6, 4), (ratchet.CEILING, 4, 6)]:
            with self.subTest(direction=direction):
                self.assertTrue(direction.regressed(worse, 5))
                self.assertFalse(direction.regressed(better, 5))
                self.assertFalse(direction.regressed(5, 5))
                self.assertFalse(direction.improved(5, 5))
                seed = ratchet.Seed(direction, False)
                self.assertEqual(seed.choose("bootstrap", None, 0), 0)
                self.assertEqual(seed.choose("better", 5, better), better)
                self.assertEqual(seed.choose("worse", 5, worse), 5)
                self.assertEqual(seed.choose("equal", 5, 5), 5)
                self.assertEqual(seed.kept, 2)
                allowed = ratchet.Seed(direction, True)
                self.assertEqual(allowed.choose("worse", 5, worse), worse)
                self.assertEqual(allowed.choose("better", 5, better), better)

    def test_zero_is_a_real_value_and_bound(self):
        self.assertTrue(ratchet.FLOOR.regressed(0, 1))
        self.assertTrue(ratchet.CEILING.regressed(1, 0))
        self.assertEqual(ratchet.Seed(ratchet.FLOOR, False).choose("a", 1, 0), 1)
        self.assertEqual(ratchet.Seed(ratchet.CEILING, False).choose("a", 0, 1), 0)

    def test_floor_and_ceiling_seed_reports(self):
        for direction, better, worse, report in [
            (ratchet.FLOOR, 3, 1, "crates\n  NEW:    a=0\n  RAISED: b 2->3\n"
             "  LOWERED (--allow-lower): c 2->1\n  kept:   1 unchanged\n"),
            (ratchet.CEILING, 1, 3, "crate(s) total\n  NEW:     a=0\n  LOWERED: b 2->1\n"
             "  RAISED (--allow-higher): c 2->3 (--allow-higher)\n  kept:    1 unchanged\n"),
        ]:
            with self.subTest(direction=direction), ratchet.fixtures({}, {}) as (path, _):
                seed = ratchet.Seed(direction, True)
                rows = {"d": seed.choose("d", 2, 2), "a": seed.choose("a", None, 0),
                        "b": seed.choose("b", 2, better), "c": seed.choose("c", 2, worse)}
                rc, output = ratchet.capture(seed.write, path, {"crates": rows})
                self.assertEqual((rc, output), (0, f"seeded {path}: 4 {report}"))
                self.assertEqual(Path(path).read_text(), json.dumps(
                    {"crates": {"a": 0, "b": better, "c": worse, "d": 2}}, indent=2) + "\n")

    def test_erosion_distinguishes_absent_from_zero_and_failed_measurements(self):
        baseline = {"z": 0, "b": 2, "a": 4, "x": 6}
        run = {"a": None, "b": 0, "x": {"measured": False}, "new": 1}
        present, missing = ratchet.split_rows(baseline, run, lambda bound: bound + 1)
        self.assertEqual(present, [("b", 2, 3, 0), ("x", 6, 7, {"measured": False})])
        self.assertEqual(missing, {"a": 5, "z": 1})
        for rows, strict in [(missing, False), ({}, True)]:
            self.assertEqual(ratchet.capture(ratchet.report_missing, rows, strict, "absent"),
                             (False, ""))
        self.assertEqual(ratchet.capture(ratchet.report_missing, missing, True, "absent"),
                         (True, "::error::2 absent (--require-all): a, z\n"))

    def test_empty_run_still_reports_all_absent_rows(self):
        missing = ratchet.missing_rows({"only": 0}, {})
        self.assertEqual(ratchet.capture(ratchet.report_missing, missing, True, "absent"),
                         (True, "::error::1 absent (--require-all): only\n"))

    def test_flags_are_directional_and_modes_are_exclusive(self):
        for direction, flag, wrong in [(ratchet.FLOOR, "--allow-lower", "--allow-higher"),
                                       (ratchet.CEILING, "--allow-higher", "--allow-lower")]:
            parser = argparse.ArgumentParser(prog="fixture")
            ratchet.add_modes(parser)
            ratchet.add_options(parser, direction, require_help="require all")
            opts = parser.parse_args(["--seed", flag])
            self.assertTrue(opts.seed and getattr(opts, flag[2:].replace("-", "_")))
            self.assertFalse(opts.require_all)
            self.assertTrue(parser.parse_args(["--check", "--require-all"]).require_all)
            for invalid in [[], ["--seed", "--check"], ["--seed", wrong]]:
                with self.subTest(args=invalid):
                    rc, output = ratchet.capture(parser.parse_args, invalid)
                    self.assertEqual(rc, 2)
                    self.assertIn("fixture: error:", output)

    def test_baseline_bytes_and_fixture_isolation(self):
        with ratchet.fixtures({"z": "é", "a": 1}, []) as (path, current):
            self.assertEqual(Path(path).read_bytes(), b'{\n  "z": "\\u00e9",\n  "a": 1\n}\n')
            self.assertEqual(ratchet.load(current), [])
            with self.assertRaises(KeyError):
                ratchet.existing_crates(path)
        self.assertFalse(Path(current).exists())
        self.assertEqual(ratchet.existing_crates(path), {})
        with self.assertRaises(FileNotFoundError):
            ratchet.load(path)


class GateEntryPointTest(unittest.TestCase):
    # Use only private script copies, including for the source-scanning gates.
    SMOKE_FLAGS = {
        "coverage-gate": "--self-test",
        "coverage-presence": "--help",
        "mutants-gate": "--help",
        "unsafe-gate": "--list",
        "perf-gate": "--self-test",
    }

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.shared = Path(temp.name) / "shared"
        self.local = Path(temp.name) / "local"
        for tree in (self.shared, self.local):
            (tree / "scripts").mkdir(parents=True)
            (tree / "bench").mkdir()
        shutil.copytree(SCRIPTS / "lib", self.shared / "scripts/lib",
                        ignore=shutil.ignore_patterns("__pycache__"))
        for gate in self.SMOKE_FLAGS:
            shutil.copyfile(SCRIPTS / f"{gate}.py", self.shared / "scripts" / f"{gate}.py")

    def run_python(self, *args, env=None, expected=0):
        result = subprocess.run([sys.executable, *args], cwd=self.shared, env=env,
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, expected, result.stderr + result.stdout)
        return result.stdout

    def test_script_and_module_imports_in_fresh_interpreters(self):
        foreign = self.local / "lib"
        foreign.mkdir()
        (foreign / "__init__.py").touch()
        # Give -m its package root even when the caller sets PYTHONSAFEPATH.
        env = dict(os.environ, PYTHONPATH=os.pathsep.join([str(self.local), str(self.shared)]))
        for gate, flag in self.SMOKE_FLAGS.items():
            script = f"scripts/{gate}.py"
            for entry in [[script], ["-I", script], ["-m", f"scripts.{gate}"]]:
                with self.subTest(entry=entry):
                    self.run_python(*entry, flag, env=env)

    def test_file_import_preserves_search_path(self):
        # A separate process per gate keeps an earlier import from supplying lib.
        probe = """\
import importlib.util
import sys
before = sys.path.copy()
spec = importlib.util.spec_from_file_location("gate", sys.argv[1])
spec.loader.exec_module(importlib.util.module_from_spec(spec))
assert sys.path == before, sys.path
"""
        for gate in self.SMOKE_FLAGS:
            with self.subTest(gate=gate):
                self.run_python("-I", "-c", probe, f"scripts/{gate}.py")

    def run_link(self, gate, *args, expected=0):
        script = self.local / "scripts" / f"{gate}.py"
        script.symlink_to(self.shared / "scripts" / script.name)
        # The working directory and the library both point away from the invoking tree.
        return self.run_python("-I", script, *args, expected=expected)

    def test_symlinked_presence_checks_the_local_floor(self):
        crate = self.local / "crates/sample"
        crate.mkdir(parents=True)
        (crate / "Cargo.toml").touch()
        for tree, floor in [(self.shared, 0), (self.local, 1)]:
            (tree / "bench/coverage-presence.json").write_text(json.dumps(
                {"crates": {"sample": {"min_tests": floor}}}))
        output = self.run_link("coverage-presence", "--check", expected=1)
        self.assertIn("0 tests < floor 1", output)

    def test_symlinked_unsafe_gate_reads_the_invoking_tree(self):
        register = self.local / "compliance/memsafety/unsafe-register.md"
        register.parent.mkdir(parents=True)
        register.write_text("Site | Kind\n---|---\n`crates/sample/lib.rs first fn` | unsafe fn\n")
        crate = self.local / "crates/sample"
        crate.mkdir(parents=True)
        (crate / "lib.rs").write_text("unsafe fn first() {}\n")
        self.assertIn("register total = 1, live total = 1", self.run_link("unsafe-gate", "--check"))

    def test_symlinked_gates_write_only_to_the_invoking_tree(self):
        (self.local / "crates").mkdir()
        summary = self.local / "summary.json"
        summary.write_text('{"crates":{}}')
        current = self.local / "current.json"
        current.write_text('[{"name":"store_bytes_per_triple","value":1}]')
        shard = self.local / "sample-shard-1-1"
        shard.mkdir()
        (shard / "outcomes.json").write_text('{"missed":1,"caught":0,"timeout":0,"unviable":0}')
        (shard / "mutants.json").write_text('[{}]')
        for gate, baseline, args in [
            ("coverage-presence", "coverage-presence.json", ["--seed"]),
            ("coverage-gate", "coverage-floor.json", ["--seed", summary]),
            ("mutants-gate", "mutants-baseline.json", ["--seed", shard / "outcomes.json"]),
            ("perf-gate", "perf-baseline.json", ["--update-baseline", current]),
        ]:
            with self.subTest(gate=gate):
                output = self.run_link(gate, *args)
                self.assertFalse((self.shared / "bench" / baseline).exists(), output)
                self.assertTrue((self.local / "bench" / baseline).is_file(), output)
                if gate == "perf-gate":
                    printed = self.local / "scripts/../bench" / baseline
                    self.assertIn(f"wrote {printed}\n", output)


if __name__ == "__main__":
    unittest.main()
