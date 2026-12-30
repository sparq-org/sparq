#!/usr/bin/env python3
"""Keep each workflow's selected Rust compiler in sync with its installation (#4175).

The repository pin overrides rustup default. A job-wide RUSTUP_TOOLCHAIN
selects the installed compiler for the other steps in that job.
"""
from __future__ import annotations

from pathlib import Path
import re
import subprocess
import sys
import tomllib
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import workflow_loader, workflow_paths, yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()
WorkflowLoader = workflow_loader(yaml)
ROOT = Path(__file__).resolve().parents[2]
WORKFLOWS = ROOT / ".github" / "workflows"

# An exception must name the file, job and exact expression, with a reason here.
# It never waives equality with the job environment.
ALLOWED_EXPRESSIONS: set[tuple[str, str, str]] = set()


class RustToolchains(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.docs = {}
        cls.errors = []
        for path in workflow_paths(WORKFLOWS):
            try:
                with path.open(encoding="utf-8") as stream:
                    doc = yaml.load(stream, Loader=WorkflowLoader)
                if not isinstance(doc, dict) or not isinstance(doc.get("jobs"), dict) or not doc["jobs"]:
                    raise ValueError("expected a nonempty jobs mapping")
                cls.docs[path.name] = doc
            except (OSError, ValueError, yaml.YAMLError) as exc:
                cls.errors.append(f"{path.name}: {exc}")

    def test_all_workflows_are_readable_and_have_unique_keys(self):
        self.assertFalse(self.errors, "\n".join(self.errors))
        self.assertIn("ci.yml", self.docs)

    def jobs(self):
        for path, doc in self.docs.items():
            for name, job in doc["jobs"].items():
                yield path, name, job

    def test_rustup_toolchain_is_absent_at_workflow_scope(self):
        for path, doc in self.docs.items():
            with self.subTest(workflow=path):
                self.assertNotIn("RUSTUP_TOOLCHAIN", doc.get("env", {}))

    def test_rustup_toolchain_is_absent_at_step_scope(self):
        for path, name, job in self.jobs():
            for i, step in enumerate(job.get("steps", [])):
                with self.subTest(workflow=path, job=name, step=i):
                    self.assertNotIn("RUSTUP_TOOLCHAIN", step.get("env", {}))

    def sites(self):
        for path, name, job in self.jobs():
            # Callers of reusable workflows can also supply inputs.
            for index, site in enumerate([job, *job.get("steps", [])]):
                yield path, name, job, index, site

    def test_toolchain_references_and_inputs_are_resolvable(self):
        for path, name, _, index, site in self.sites():
            with self.subTest(workflow=path, job=name, site=index):
                uses = site.get("uses", "")
                self.assertIsInstance(uses, str)
                self.assertNotIn("${{", uses, "cannot resolve action reference")
                if uses.strip().lower().startswith("dtolnay/rust-toolchain"):
                    self.assertRegex(uses, r"(?i)^dtolnay/rust-toolchain@[\w./-]+$")
                inputs = site.get("with", {})
                self.assertIsInstance(inputs, dict, "cannot resolve action inputs")
                if "toolchain" in inputs:
                    value = inputs["toolchain"]
                    self.assertIsInstance(value, str)
                    self.assertTrue(value.strip(), "empty toolchain input")

    def inputs(self):
        for path, name, job, index, site in self.sites():
            fields = site.get("with")
            if isinstance(fields, dict) and "toolchain" in fields:
                yield path, name, job, index, fields["toolchain"]

    def test_each_toolchain_input_matches_the_job_environment(self):
        for path, name, job, index, value in self.inputs():
            with self.subTest(workflow=path, job=name, site=index):
                env = job.get("env", {})
                self.assertIsInstance(env, dict)
                self.assertIn("RUSTUP_TOOLCHAIN", env)
                self.assertEqual(env["RUSTUP_TOOLCHAIN"], value)

    def test_toolchain_expressions_require_an_explicit_allowance(self):
        for path, name, _, index, value in self.inputs():
            if isinstance(value, str) and "${{" in value:
                with self.subTest(workflow=path, job=name, site=index):
                    self.assertIn((path, name, value), ALLOWED_EXPRESSIONS)

    def test_only_the_root_toolchain_file_selects_rust(self):
        # Include new files in local runs. A compiler build config with a similar
        # prefix is not one of rustup's two override filenames.
        paths = subprocess.check_output(
            ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--",
             "rust-toolchain", "rust-toolchain.toml", "*/rust-toolchain", "*/rust-toolchain.toml"],
            cwd=ROOT, text=True,
        ).rstrip("\0").split("\0")
        self.assertEqual(paths, ["rust-toolchain.toml"])
        pin = ROOT / "rust-toolchain.toml"
        self.assertTrue(pin.is_file(), f"missing {pin.name}")
        with pin.open("rb") as stream:
            self.assertTrue(tomllib.load(stream)["toolchain"]["channel"])

    def test_msrv_matches_workspace_rust_version(self):
        with (ROOT / "Cargo.toml").open("rb") as stream:
            floor = tomllib.load(stream)["workspace"]["package"]["rust-version"]
        job = self.docs["ci.yml"]["jobs"]["msrv"]
        self.assertNotIn("if", job)
        self.assertEqual(job.get("env", {}).get("RUSTUP_TOOLCHAIN"), floor)
        # This lane uses explicit rustup commands instead of an action.
        commands = []
        for step in job["steps"]:
            for line in step.get("run", "").splitlines():
                match = re.match(r"^\s*rustup\s+(toolchain install|default)\s+(\S+)", line)
                if match:
                    self.assertNotIn("if", step)
                    commands.append(match.groups())
        self.assertEqual(commands, [("toolchain install", floor), ("default", floor)])


if __name__ == "__main__":
    unittest.main()
