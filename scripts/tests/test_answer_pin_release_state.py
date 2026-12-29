#!/usr/bin/env python3
"""The answer-receipt pin is enforced while a release is pending, and only then.

The pin comparison was failing mid-job on every `main` push since the last release,
skipping the real proof, the typed replay and the evidence upload with it. These tests pin
the replacement: who decides, that the decision fails closed, and that the decision cannot
reach any step but the pin comparison.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import answer_pin_release_state as pin  # noqa: E402
from lib import release_tags  # noqa: E402

WORKFLOW = ROOT / ".github/workflows/zk-exact-evaluator.yml"
EXAMPLE = ROOT / "zk/sparql-evaluator/host/examples/answer_receipt.rs"
BUILD_RS = ROOT / "zk/sparql-evaluator/methods/build.rs"
TEST_NAME = "answer_fixture_matches_the_embedded_guest"


def fn_body(source: str, name: str) -> str:
    """The braces-matched body of `fn <name>`, so a doc comment cannot leak into it."""
    start = source.index(f"fn {name}(")
    opening = source.index("{", start)
    depth, position = 0, opening
    for position in range(opening, len(source)):
        if source[position] == "{":
            depth += 1
        elif source[position] == "}":
            depth -= 1
            if depth == 0:
                break
    return source[opening:position + 1]


def forge(refs: list[str] | None = None, *, fails: bool = False, raw: str | None = None):
    """A fake `gh api` that answers the matching-refs call."""
    def run(argv):
        assert argv[0] == "gh" and argv[1] == "api", argv
        assert "-X" not in argv, f"the decision must only read: {argv}"
        if fails:
            raise subprocess.CalledProcessError(1, argv)
        if raw is not None:
            return raw
        return json.dumps([{"ref": ref} for ref in (refs or [])])
    return run


class Decision(unittest.TestCase):
    """`decide()` over the tag list."""

    def setUp(self):
        patch = mock.patch.dict(os.environ, {"GITHUB_REPOSITORY": "o/r"})
        patch.start()
        self.addCleanup(patch.stop)
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(lambda: None)
        self.write_version("0.1.9")

    def write_version(self, version: str | None, body: str | None = None):
        text = body if body is not None else (
            "[workspace]\nmembers = []\n\n[workspace.package]\n"
            + (f'version = "{version}"\n' if version else "")
        )
        (self.root / "Cargo.toml").write_text(text, encoding="utf-8")

    def test_an_exact_tag_for_the_workspace_version_relaxes_the_check(self):
        enforced, reason = pin.decide(self.root, forge(["refs/tags/v0.1.9"]))
        self.assertFalse(enforced, reason)
        self.assertIn("NOT ENFORCED", reason)
        self.assertIn("v0.1.9", reason)

    def test_no_tag_for_the_workspace_version_enforces(self):
        enforced, reason = pin.decide(self.root, forge(["refs/tags/v0.1.8"]))
        self.assertTrue(enforced, reason)
        self.assertIn("ENFORCED", reason)
        self.assertIn("pending", reason)

    def test_an_empty_tag_list_enforces(self):
        enforced, reason = pin.decide(self.root, forge([]))
        self.assertTrue(enforced, reason)

    def test_a_prefix_match_is_not_this_versions_tag(self):
        # matching-refs answers a prefix: `v0.1.1` also returns `v0.1.10`. Treating that
        # as released would relax the check for a version that was never tagged.
        self.write_version("0.1.1")
        enforced, reason = pin.decide(self.root, forge(["refs/tags/v0.1.10"]))
        self.assertTrue(enforced, reason)

    def test_an_unreadable_tag_list_enforces(self):
        enforced, reason = pin.decide(self.root, forge(fails=True))
        self.assertTrue(enforced, reason)
        self.assertIn("could not read the remote tag list", reason)

    def test_a_tag_list_that_is_not_json_enforces(self):
        enforced, reason = pin.decide(self.root, forge(raw="<html>502</html>"))
        self.assertTrue(enforced, reason)

    def test_a_tag_list_that_is_not_a_list_enforces(self):
        enforced, reason = pin.decide(self.root, forge(raw='{"message": "Not Found"}'))
        self.assertTrue(enforced, reason)

    def test_no_repository_name_enforces(self):
        with mock.patch.dict(os.environ, {}, clear=True):
            enforced, reason = pin.decide(self.root, forge(["refs/tags/v0.1.9"]))
        self.assertTrue(enforced, reason)
        self.assertIn("repository name", reason)

    def test_a_manifest_without_a_workspace_version_enforces(self):
        self.write_version(None)
        enforced, reason = pin.decide(self.root, forge(["refs/tags/v0.1.9"]))
        self.assertTrue(enforced, reason)
        self.assertIn("workspace.package", reason)

    def test_an_unparsable_manifest_enforces(self):
        self.write_version(None, body="[workspace\n")
        enforced, reason = pin.decide(self.root, forge(["refs/tags/v0.1.9"]))
        self.assertTrue(enforced, reason)

    def test_a_missing_manifest_enforces(self):
        (self.root / "Cargo.toml").unlink()
        enforced, reason = pin.decide(self.root, forge(["refs/tags/v0.1.9"]))
        self.assertTrue(enforced, reason)


class Variable(unittest.TestCase):
    """`main()` writes the sentinel only when the check is relaxed, and never fails."""

    def run_main(self, enforced: bool):
        environment = Path(tempfile.mkdtemp()) / "env"
        environment.write_text("", encoding="utf-8")
        with mock.patch.object(pin, "decide", return_value=(enforced, "because")), \
                mock.patch.dict(os.environ, {"GITHUB_ENV": str(environment)}):
            code = pin.main([])
        return code, environment.read_text(encoding="utf-8")

    def test_the_relaxed_case_exports_the_sentinel(self):
        code, written = self.run_main(enforced=False)
        self.assertEqual(code, 0)
        self.assertEqual(written.strip(), "SPARQ_ANSWER_PIN_DRIFT_OK=released")

    def test_the_enforced_case_exports_nothing(self):
        code, written = self.run_main(enforced=True)
        self.assertEqual(code, 0)
        self.assertEqual(written, "")

    def test_the_decision_never_fails_the_job(self):
        # It decides what to require; it must not be the thing that reddens the lane.
        with mock.patch.object(pin, "decide", return_value=(True, "because")), \
                mock.patch.dict(os.environ, {}, clear=True):
            self.assertEqual(pin.main([]), 0)


class ExampleSwitch(unittest.TestCase):
    """The example reads the variable in exactly one place, and unset enforces."""

    def setUp(self):
        self.source = EXAMPLE.read_text(encoding="utf-8")

    def test_only_the_pin_test_reads_the_variable(self):
        reads = re.findall(rf'std::env::var\("{pin.VARIABLE}"\)', self.source)
        self.assertEqual(len(reads), 1, f"{len(reads)} readers of the switch")
        self.assertIn(pin.VARIABLE, fn_body(self.source, TEST_NAME),
                      "the read moved out of the pin test")

    def test_the_other_tests_are_not_switchable(self):
        other = "fn refuses_substituted_image_and_development_receipt"
        self.assertIn(other, self.source, "the substitution test is gone")
        self.assertNotIn(pin.VARIABLE, fn_body(self.source, other.removeprefix("fn ")))

    def test_only_the_exact_sentinel_relaxes_the_check(self):
        # Any other value, and the unset case, must fall through to the assertions.
        guard = re.search(
            r'std::env::var\("SPARQ_ANSWER_PIN_DRIFT_OK"\)\s*\.is_ok_and\('
            r'\|value\| value == "([^"]+)"\)', self.source)
        self.assertIsNotNone(guard, "the switch is no longer an exact-value test")
        self.assertEqual(guard.group(1), pin.SENTINEL)

    def test_the_relaxed_branch_still_reads_the_pin_fixture(self):
        # Reading it is what catches a pin file that stopped being valid JSON.
        test = self.source.split(f"fn {TEST_NAME}()", 1)[1]
        pin_read = test.index("answers-authrdf-pin.json")
        switch = test.index(pin.VARIABLE)
        self.assertLess(pin_read, switch, "the fixture is no longer parsed before the switch")

    def test_the_example_is_not_a_guest_image_input(self):
        # methods/build.rs names the guest sources; a host example among them would make
        # this edit change the image ID, which is the thing being compared.
        build = BUILD_RS.read_text(encoding="utf-8")
        listed = re.findall(r'"((?:crates|vendor|zk|Cargo)[^"]*)"', build)
        self.assertIn("zk/sparql-evaluator/methods/guest-authrdf", listed, listed)
        for source in listed:
            self.assertFalse(source.startswith("zk/sparql-evaluator/host"),
                             f"{source} makes the host crate a guest input")


class WorkflowWiring(unittest.TestCase):
    """A stale pin is news, but it must not skip the proof or the evidence."""

    def setUp(self):
        self.text = WORKFLOW.read_text(encoding="utf-8")
        self.steps = re.findall(r"^      - name: (.+)$", self.text, re.M)

    def index(self, fragment: str) -> int:
        for position, name in enumerate(self.steps):
            if fragment in name:
                return position
        self.fail(f"no step named like {fragment!r} in {self.steps}")

    def test_the_bridge_step_skips_the_pin_comparison(self):
        bridge = self.text.split("- name: Test the answer receipt bridge", 1)[1]
        bridge = bridge.split("\n      - name:", 1)[0]
        self.assertIn(f"--skip {TEST_NAME}", bridge)

    def test_the_pin_comparison_runs_as_its_own_step_after_the_evidence(self):
        pin_step = self.index("Answer receipt pin matches the embedded guest")
        for earlier in ("Export source-bound actual guest and genuine proof evidence",
                        "Required original-fixture typed replay"):
            self.assertLess(self.index(earlier), pin_step,
                            f"{earlier} would be skipped by a stale pin")

    def test_the_decision_runs_immediately_before_the_comparison(self):
        self.assertEqual(self.index("Decide whether the answer pin is enforced") + 1,
                         self.index("Answer receipt pin matches the embedded guest"))

    def test_the_comparison_selects_exactly_that_test(self):
        step = self.text.split("- name: Answer receipt pin matches the embedded guest", 1)[1]
        step = step.split("\n      - name:", 1)[0]
        self.assertIn(f"--example answer_receipt {TEST_NAME}", step)
        self.assertIn("--exact", step)
        self.assertIn("--nocapture", step, "the notice would not be visible in the log")

    def test_the_comparison_is_not_softened(self):
        step = self.text.split("- name: Answer receipt pin matches the embedded guest", 1)[1]
        step = step.split("\n      - name:", 1)[0]
        for escape in ("continue-on-error", "|| true", "if: always()"):
            self.assertNotIn(escape, step, "a stale pin must still fail the job")

    def test_the_evidence_upload_still_runs_whatever_the_pin_says(self):
        upload = self.text.split("- name: Upload exact artifact and campaign evidence", 1)[1]
        upload = upload.split("\n      - name:", 1)[0]
        self.assertIn("if: always()", upload)
        self.assertGreater(self.index("Upload exact artifact and campaign evidence"),
                           self.index("Answer receipt pin matches the embedded guest"))

    def test_the_workflow_never_sets_the_variable_itself(self):
        # Only scripts/answer_pin_release_state.py may relax the check: a `SPARQ_...: x`
        # env key or a hand-rolled $GITHUB_ENV write here would bypass the tag read.
        assignments = re.findall(rf"^(?!\s*#).*{pin.VARIABLE}\s*[:=].*$", self.text, re.M)
        self.assertEqual(assignments, [], assignments)
        self.assertNotIn("GITHUB_ENV", self.text)
        decision = self.text.split("- name: Decide whether the answer pin is enforced", 1)[1]
        decision = decision.split("\n      - name:", 1)[0]
        self.assertIn("python3 scripts/answer_pin_release_state.py", decision)


if __name__ == "__main__":
    unittest.main(verbosity=2)
