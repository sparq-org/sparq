#!/usr/bin/env python3
"""scripts/coverage.sh and the ci.yml matrices must agree on the shards (#6121).

`coverage.sh --check-shards` proves that the shards partition the crates, but not that a
runner leg exists for each one: a shard no matrix names is measured by nothing. Only
`--print-crates` is executed, so there is no cargo, network or measurement.
"""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import yaml_or_local_skip  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]


def crates(**selection):
    env = {k: v for k, v in os.environ.items() if not k.startswith("COVERAGE_")}
    result = subprocess.run(["bash", str(ROOT / "scripts/coverage.sh"), "--print-crates"],
                            env={**env, **selection}, capture_output=True, text=True)
    if result.returncode:
        raise AssertionError(result.stderr)
    return [line for line in result.stdout.splitlines() if line.startswith("sparq-")]


class EngineShard(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="engine shard ")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.script = self.root / "scripts/coverage-engine-shard.sh"
        self.script.parent.mkdir()
        self.script.write_bytes((ROOT / "scripts" / self.script.name).read_bytes())
        cargo = self.root / "cargo"
        cargo.write_text("""#!/bin/bash
echo "$*" >> calls
case "$*" in
  "llvm-cov show-env --export-prefix") exit 17 ;;
  "llvm-cov report"*) exit 18 ;;
  "llvm-cov nextest"*) mkdir -p target/llvm-cov-target
    if [[ "$*" != *count:2/3* ]]; then touch target/llvm-cov-target/test.profraw; fi ;;
esac
""")
        cargo.chmod(0o755)

    def invoke(self, *args):
        return subprocess.run(["bash", self.script, *args], cwd=self.root,
                              env={"PATH": f"{self.root}:/usr/bin:/bin"},
                              capture_output=True, text=True)

    def test_last_partition(self):
        self.assertEqual(self.invoke("run", "4", "3").returncode, 2)
        self.assertEqual(self.invoke("run", "3", "3").returncode, 0)
        self.assertIn("--partition count:3/3", (self.root / "calls").read_text())

    def test_failed_exports_stop_before_compile(self):
        self.assertEqual(self.invoke("build-objects").returncode, 17)
        self.assertNotIn("nextest", (self.root / "calls").read_text())

    def test_partition_requires_profiles(self):
        self.assertNotEqual(self.invoke("run", "2", "3").returncode, 0)

    def test_build_script_profiles_cannot_supply_missing_partitions(self):
        (self.root / "target/llvm-cov-target").mkdir(parents=True)
        (self.root / "target/build.profraw").touch()
        result = self.invoke("report", "result.json")
        self.assertEqual(result.returncode, 1)
        self.assertIn("NO .profraw", result.stdout)
        self.assertFalse((self.root / "calls").exists())


class CoverageShards(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        yaml = yaml_or_local_skip(whole_file=False)
        jobs = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())["jobs"]
        cls.measure, cls.nightly = jobs["coverage-measure"], jobs["coverage-nightly"]
        cls.tracked = crates()

    def union(self, job, tier):
        return [crate for shard in job["strategy"]["matrix"]["shard"]
                for crate in crates(COVERAGE_SHARD=str(shard), COVERAGE_TIER=tier)]

    def test_every_nightly_leg_together_measures_each_tracked_crate_once(self):
        self.assertCountEqual(self.union(self.nightly, "nightly"), self.tracked)

    def test_dispatch_legs_leave_only_the_engine_to_its_own_pipeline(self):
        self.assertCountEqual(self.union(self.measure, "per-commit") + ["sparq-engine"],
                              self.tracked)
        legs = self.measure["strategy"]["matrix"]["shard"]
        self.assertIn(f"(shard ${{{{ matrix.shard }}}}/{len(legs)})", self.measure["name"])

    def test_both_measure_steps_pass_their_shard(self):
        for job, tier in ((self.measure, None), (self.nightly, "nightly")):
            env = next(s["env"] for s in job["steps"] if "./scripts/coverage.sh" in s.get("run", ""))
            self.assertEqual(env["COVERAGE_SHARD"], "${{ matrix.shard }}")
            self.assertEqual(env.get("COVERAGE_TIER"), tier)


class CoverageFloor(unittest.TestCase):
    def test_check_tracked_fails_when_a_crate_loses_its_row(self):
        rows = json.loads((ROOT / "bench/coverage-floor.json").read_text())
        self.assertEqual(self.check_tracked(rows).returncode, 0)
        del rows["crates"]["sparq-lws-core"]
        result = self.check_tracked(rows)
        self.assertEqual(result.returncode, 1)
        self.assertIn("sparq-lws-core: no row", result.stdout + result.stderr)

    def check_tracked(self, rows):
        with tempfile.TemporaryDirectory() as scratch:
            floor = Path(scratch, "floor.json")
            floor.write_text(json.dumps(rows))
            return subprocess.run([sys.executable, str(ROOT / "scripts/coverage-gate.py"),
                                   "--check-tracked", "--floor", str(floor)],
                                  capture_output=True, text=True)


if __name__ == "__main__":
    unittest.main()
