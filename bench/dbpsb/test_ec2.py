"""Exercise the full DBPSB runner on a local compressed graph."""

import bz2
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
CLI = ROOT / "target/debug/sparq-cli"
DATA = b"""<urn:a> <http://dbpedia.org/ontology/birthPlace> <urn:p> .
<urn:b> <http://dbpedia.org/ontology/birthPlace> <urn:p> .
<urn:c> <http://dbpedia.org/ontology/deathPlace> <urn:p> .
<urn:c> <http://dbpedia.org/ontology/country> <urn:x> .
<urn:d> <http://dbpedia.org/ontology/deathPlace> <urn:p> .
"""
EXPECTED = "h01\t2\nh02\t2\nh03\t4\n"


class HeavyQueries(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.data = self.work / "mappingbased-objects_lang=en.ttl.bz2"
        self.data.write_bytes(bz2.compress(DATA))
        self.expected = self.work / "reference.tsv"
        self.expected.write_text(EXPECTED)

    def run_fixture(self, **env):
        return subprocess.run(
            [sys.executable, HERE / "run-ec2.py", "--data", self.data, "--expected", self.expected],
            env={**os.environ, "DBPSB_CLI": str(CLI), **env}, timeout=30,
            capture_output=True, text=True,
        )

    def assert_failure(self, result, diagnostic):
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(diagnostic, result.stderr)
        self.assertFalse(result.stdout)

    def test_counts(self):
        result = self.run_fixture()
        self.assertEqual(result.returncode, 0, result.stderr)
        rows = [line.split("\t") for line in result.stdout.splitlines()]
        self.assertEqual([(name, count) for name, count, _ in rows], [
            ("dbpsb_full_h01_count_us", "2"), ("dbpsb_full_h02_count_us", "2"),
            ("dbpsb_full_h03_count_us", "4"),
        ])

    def test_wrong_count(self):
        for name in ("h01", "h02", "h03"):
            with self.subTest(name=name):
                self.expected.write_text(EXPECTED.replace(name + "\t", name + "\t9"))
                self.assert_failure(self.run_fixture(), f"{name} count=")

    def test_missing_reference(self):
        self.expected.write_text("h01\t2\nh03\t4\n")
        self.assert_failure(self.run_fixture(), "missing reference for h02")
        self.expected.unlink()
        self.assert_failure(self.run_fixture(), "missing full DBPSB reference")

    def test_unknown_full_counts_stop_before_fetch(self):
        self.expected.write_text("# Unknown counts\n")
        result = subprocess.run(
            [sys.executable, HERE / "run-ec2.py", "--check-references", "--expected", self.expected],
            text=True, capture_output=True,
        )
        self.assert_failure(result, "missing reference for h01, h02, h03")

    def test_launcher_checks_references_before_setup(self):
        # Isolate the launcher from real provisioning tools. Stop at the first
        # setup command even when the references are complete.
        scripts = self.work / "scripts"
        scripts.mkdir()
        launcher = scripts / "ec2-bench.sh"
        shutil.copy(ROOT / "scripts/ec2-bench.sh", launcher)
        suite = self.work / "bench/dbpsb"
        suite.mkdir(parents=True)
        shutil.copy(HERE / "run-ec2.py", suite)
        counts = suite / "expected-counts-ec2.tsv"
        tools = self.work / "bin"
        tools.mkdir()
        (tools / "python3").symlink_to(sys.executable)
        (tools / "dirname").symlink_to(shutil.which("dirname"))
        stop = tools / "mktemp"
        stop.write_text("#!/bin/sh\necho 'setup reached' >&2\nexit 42\n")
        stop.chmod(0o755)

        def launch():
            return subprocess.run(
                [shutil.which("bash"), launcher], cwd=self.work,
                env={"PATH": str(tools), "GITHUB_SHA": "fixture", "BENCH_DBPSB_EC2": "1"},
                text=True, capture_output=True, timeout=10,
            )

        counts.write_text("# Unknown counts\n")
        result = launch()
        self.assert_failure(result, "missing reference for h01, h02, h03")
        self.assertNotIn("setup reached", result.stderr)
        counts.write_text(EXPECTED)
        result = launch()
        self.assertEqual(result.returncode, 42, result.stderr)
        self.assertIn("setup reached", result.stderr)

    def test_query_errors(self):
        cli = self.work / "cli"
        for body, message in [
            ("exec sleep 10", "h01 timed out"),
            ("exit 7", "h01 failed with exit status 7"),
            ("printf 'h01\\tERROR\\tparse error\\n'", "h01 failed or returned invalid bench output"),
            ("printf 'h01\\t1\\tbad\\n'", "h01 failed or returned invalid bench output"),
        ]:
            with self.subTest(body=body):
                cli.write_text("#!/bin/sh\n" + body + "\n")
                cli.chmod(0o755)
                self.assert_failure(self.run_fixture(DBPSB_CLI=str(cli),
                                                     DBPSB_QUERY_TIMEOUT_SECONDS="1"), message)

    def test_explicit_suite_uses_verified_compressed_file(self):
        suite = self.work / "bench/dbpsb"
        shutil.copytree(HERE, suite)
        (suite / "expected-counts-ec2.tsv").write_text(EXPECTED)
        # Pin the test cache to the fixture and forbid any download.
        fetch = suite / "fetch.sh"
        digest = hashlib.sha256(self.data.read_bytes()).hexdigest()
        lines = [f'SLICE_SHA256="{digest}"' if line.startswith("SLICE_SHA256=") else line
                 for line in fetch.read_text().splitlines()]
        fetch.write_text("\n".join(lines) + "\n")
        release = self.work / "target/release"
        release.mkdir(parents=True)
        (release / "sparq-cli").symlink_to(CLI)
        curl = release / "curl"
        curl.write_text("#!/bin/sh\nexit 1\n")
        curl.chmod(0o755)
        env = dict(os.environ, DBPSB_CACHE=str(self.work), CARGO_TARGET_DIR="target",
                   PATH=f"{release}:{os.environ['PATH']}")
        result = subprocess.run(
            ["bash", ROOT / "scripts/ci-bench.sh", "--suite", "dbpsb-ec2", "0", "out.json"],
            cwd=self.work, env=env, text=True, capture_output=True, timeout=30,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        metrics = json.loads((self.work / "out.json").read_text())
        self.assertEqual([m["name"] for m in metrics],
                         [f"dbpsb_full_h0{i}_count_us" for i in (1, 2, 3)])
        self.assertFalse(list(self.work.glob("*.nt")))


if __name__ == "__main__":
    unittest.main()
