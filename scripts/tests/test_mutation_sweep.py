#!/usr/bin/env python3
"""mutants.yml measures every part of every crate once, within bounds.

Run: python3 scripts/tests/test_mutation_sweep.py
"""
from __future__ import annotations

from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts" / "tests")]
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()


class Sweep(unittest.TestCase):
    def setUp(self):
        self.job = yaml.safe_load((ROOT / ".github/workflows/mutants.yml").read_text(
            encoding="utf-8"))["jobs"]["mutants-nightly-advisory"]
        self.matrix = self.job["strategy"]["matrix"]
        self.sweep = next(s for s in self.job["steps"] if s.get("id") == "run_mutants")

    def test_every_sharded_crate_has_its_complete_shard_set(self):
        # A missing slice would be a part of the crate that nobody measures. cargo-mutants
        # counts slices from 0 and exits with an error for `--shard n/n`.
        shards = {}
        for row in self.matrix["include"]:
            if "shard" in row:
                shards.setdefault(row["crate"], []).append(row["shard"])
        self.assertIn("sparq-engine", shards)
        for crate, found in shards.items():
            self.assertEqual(found, [f"{k}/{len(found)}" for k in range(len(found))], crate)
            # The plain list would add a leg that measures the whole crate again.
            self.assertNotIn(crate, self.matrix["crate"])

    def test_a_plain_crate_has_one_leg(self):
        self.assertEqual(set(self.matrix), {"crate", "include"})
        self.assertEqual(len(set(self.matrix["crate"])), len(self.matrix["crate"]))
        plain = [row["crate"] for row in self.matrix["include"] if "shard" not in row]
        self.assertEqual(len(set(plain)), len(plain))  # the later row would overwrite the first

    def test_a_mutant_runs_under_a_memory_limit(self):
        # Without the limit, a mutant that allocates without end takes the runner down and the
        # crate's artifact with it (#5892).
        limit, mutants = (self.sweep["run"].index(c) for c in ("\nulimit -d ", "\ncargo mutants "))
        self.assertLess(limit, mutants)

    def test_one_crate_never_stops_another(self):
        self.assertIs(self.job["strategy"]["fail-fast"], False)
        self.assertIs(self.job["continue-on-error"], True)
        self.assertIs(self.sweep["continue-on-error"], True)


if __name__ == "__main__":
    unittest.main()
