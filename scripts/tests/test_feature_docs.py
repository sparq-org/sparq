#!/usr/bin/env python3
"""Tests of scripts/feature_docs.py: which feature sets it builds, and when it fails."""
from __future__ import annotations

import contextlib
import io
from pathlib import Path
import subprocess
import sys
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import feature_docs  # noqa: E402


class FeatureSets(unittest.TestCase):
    def sets(self, **features):
        return feature_docs.feature_sets({"features": features})

    def test_a_crate_without_features_is_left_to_ci(self):
        self.assertEqual(self.sets(), [])

    def test_no_feature_and_each_feature_alone(self):
        self.assertEqual(self.sets(default=["b"], a=[], b=[], c=["a"]), ["", "a", "c"])

    def test_a_set_that_ci_or_another_feature_covers_is_not_built_again(self):
        # `x` is the default set, `all` is every feature, `alias` turns on just what `a` does.
        self.assertEqual(self.sets(default=["x"], x=[]), [""])
        self.assertEqual(self.sets(a=["dep:p"], b=[], all=["a", "b"]), ["a", "b"])

    def test_a_feature_of_a_dependency_counts(self):
        self.assertEqual(self.sets(default=[], a=["p/fast"], b=[]), ["a", "b"])


class Main(unittest.TestCase):
    def run_with(self, broken, known):
        """main() on one crate with the features `a` and `b`, where the builds `broken` fail."""
        def build(command, **_):
            feature = command[-1] if "--features" in command else ""
            return subprocess.CompletedProcess(command, int(feature in broken), stdout="output")

        packages = [{"name": "crate", "features": {"default": [], "a": [], "b": []}}]
        with (mock.patch.object(feature_docs, "workspace", return_value=packages),
              mock.patch.object(feature_docs.subprocess, "run", build),
              mock.patch.dict(feature_docs.KNOWN, {("crate", f): "why" for f in known}, clear=True),
              contextlib.redirect_stdout(io.StringIO()) as printed):
            return feature_docs.main([]), printed.getvalue()

    def test_every_build_passes(self):
        self.assertEqual(self.run_with([], [])[0], 0)

    def test_one_failure_fails_and_names_the_command(self):
        status, printed = self.run_with(["b"], [])
        self.assertEqual(status, 1)
        self.assertIn("::error::RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps -p crate "
                      "--no-default-features --features b\n", printed)
        self.assertNotIn("--features a", printed)

    def test_a_known_failure_passes_until_it_is_repaired(self):
        self.assertEqual(self.run_with(["a"], ["a"])[0], 0)
        self.assertEqual(self.run_with([], ["a"])[0], 1)

    def test_the_known_failures_are_builds_there_are(self):
        manifests = Path(__file__).resolve().parents[2] / "crates"
        for crate, feature in feature_docs.KNOWN:
            self.assertIn(f"\n{feature} = [", (manifests / crate / "Cargo.toml").read_text())


if __name__ == "__main__":
    unittest.main()
