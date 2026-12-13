"""Hermetic tests for the shared baseline rules. Run with unittest or directly."""

import argparse
import json
import sys
import unittest
from pathlib import Path
from unittest.mock import patch

with patch.object(sys, "path", [str(Path(__file__).resolve().parents[1]), *sys.path]):
    from lib import ratchet


class RatchetTest(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()
