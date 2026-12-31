#!/usr/bin/env python3
"""The E2E guards still run in hard jobs, and the advisory checker reads every job (#3778).

Run: python3 scripts/tests/test_e2e_guard_wiring.py
"""

from __future__ import annotations

import collections
import contextlib
import importlib.util
import io
import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _yaml_seam import yaml_or_local_skip  # noqa: E402

REPO_ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO_ROOT / "scripts"))
from lib import post_merge  # noqa: E402
from lib.post_merge import suite_paths  # noqa: E402

WORKFLOWS = REPO_ROOT / ".github" / "workflows"

# (workflow, job id, working directory, command)
GUARDS = (
    ("site-e2e.yml", "site-e2e", "site", "bash e2e/support/no-timeout-gate.sh"),
    # The whole Playwright project, so also the axe ratchet and the harness smoke.
    ("site-e2e.yml", "site-e2e", "site", "npm run test:e2e"),
    ("gui.yml", "gui-app", ".", "bash scripts/ci/tauri-driver-drift-tripwire.sh"),
    ("gui.yml", "gui-app", ".", "bash gui/e2e/support/no-sleep-gate.sh"),
    ("gui.yml", "gui-app", ".", "bash gui/e2e-playwright/support/no-timeout-gate.sh"),
    ("gui.yml", "gui-app", "gui/e2e-playwright", "npm test"),
)

# What the guards of each workflow scan or drive: a change there must start the workflow.
# Both lanes are post-merge now, so ci/post-merge.toml must list the tree, and the
# jobs carry NO event condition at all — every event that starts the workflow must run them.
TREES = {
    "site-e2e.yml": (
        "site/**", "crates/sparq-wasm/npm.toml", "crates/sparq-policy-wasm/**", "crates/sparq-policy/**",
    ),
    "gui.yml": (
        "gui/**",
        "crates/sparq-forms/tests/fixtures/*.golden.json",
        "crates/sparq-wasm/npm.toml",
        "Cargo.toml",
        "rust-toolchain.toml",
        ".cargo/config.toml",
    ),
}

# Every line that selects specs in the configuration the main-push run uses.
SELECTION = {
    "site": [
        'testDir: "./e2e",',
        r"testIgnore: [/e2e[\\/]visual[\\/]/, /e2e[\\/]nightly[\\/]/],",
        # The second project of the export run: these specs once more, on development React.
        "testMatch: CONSOLE_SPECS,",
    ],
    "gui/e2e-playwright": [
        'testDir: "./specs",',
        r"testIgnore: /.*\.web\.spec\.ts$/,",
        r"testMatch: /.*\.web\.spec\.ts$/,",
    ],
}

_spec = importlib.util.spec_from_file_location(
    "check_advisory_registry", REPO_ROOT / "scripts" / "check-advisory-registry.py"
)
checker = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(checker)


def live_jobs() -> dict[tuple[str, str], dict]:
    yaml = yaml_or_local_skip(whole_file=False)
    return {
        (path.name, job_id): job
        for path in sorted(WORKFLOWS.glob("*.y*ml"))
        for job_id, job in yaml.safe_load(path.read_text(encoding="utf-8"))["jobs"].items()
    }


class TestGuardWiring(unittest.TestCase):
    def test_every_guard_runs_in_a_hard_job(self) -> None:
        jobs = live_jobs()
        registry = checker.load_registry(REPO_ROOT)
        for workflow, job_id, cwd, command in GUARDS:
            with self.subTest(command=command, job=job_id):
                job = jobs[(workflow, job_id)]
                self.assertNotIn(job["name"], registry)
                self.assertNotIn("continue-on-error", job)
                self.assertNotIn("if", job)
                default = job.get("defaults", {}).get("run", {}).get("working-directory", ".")
                steps = [
                    step
                    for step in job["steps"]
                    if str(step.get("run")).strip() == command
                    and step.get("working-directory", default) == cwd
                ]
                self.assertEqual(len(steps), 1, f"{workflow} {job_id} must run `{command}` in {cwd}")
                self.assertFalse({"if", "continue-on-error"} & steps[0].keys())


    def test_a_change_to_the_guarded_tree_starts_the_workflow(self) -> None:
        yaml = yaml_or_local_skip(whole_file=False)
        for workflow, trees in TREES.items():
            with self.subTest(workflow=workflow):
                # PyYAML reads the key `on` as True.
                event = yaml.safe_load((WORKFLOWS / workflow).read_text(encoding="utf-8"))[True]
                self.assertNotIn("pull_request", event)
                paths = suite_paths(workflow)
                self.assertLessEqual(set(trees), set(paths))
                self.assertFalse([p for p in paths if p.startswith("!")])

    def test_no_path_filter_names_a_missing_file(self) -> None:
        for workflow in TREES:
            for path in suite_paths(workflow):
                with self.subTest(workflow=workflow, path=path):
                    self.assertTrue(any(REPO_ROOT.glob(path)), f"{path} matches nothing")

    def test_the_desktop_app_is_built_daily(self) -> None:
        """A change to an engine crate starts gui.yml too, but once a day at most."""
        yaml = yaml_or_local_skip(whole_file=False)
        gui = yaml.safe_load((WORKFLOWS / "gui.yml").read_text(encoding="utf-8"))
        self.assertEqual([entry.hours for entry in post_merge.suites()["gui.yml"]
                          if post_merge.matches(entry.paths, ["crates/sparq-engine/src/lib.rs"])],
                         [24])
        jobs = gui["jobs"]
        for job_id in ("gui-app", "tauri-build"):
            self.assertNotIn("if", jobs[job_id])
        self.assertNotIn("github.event", jobs["tauri-e2e"]["if"])
        self.assertEqual(jobs["tauri-e2e-probe"]["if"],
                         "github.event_name == 'workflow_dispatch' && inputs.probe_runs")

    def test_the_flake_probe_takes_only_a_positive_whole_number(self) -> None:
        yaml = yaml_or_local_skip(whole_file=False)
        text = (WORKFLOWS / "gui.yml").read_text(encoding="utf-8")
        self.assertEqual(re.findall(r".*\binputs\.probe_runs.*", text),
                         ["    if: github.event_name == 'workflow_dispatch' && inputs.probe_runs",
                          "      PROBE_RUNS: ${{ inputs.probe_runs }}"])
        check = yaml.safe_load(text)["jobs"]["tauri-e2e-probe"]["steps"][0]["run"]
        for value, accepted in {
            "1": True, "20": True, "": False, "0": False, "-1": False, "1.5": False, "07": False,
            "ten": False, "2 3": False, "2\n3": False, "$(id)": False,
        }.items():
            with self.subTest(value=value):
                run = subprocess.run(["bash", "-e", "-c", check], capture_output=True,
                                     env={"PROBE_RUNS": value})
                self.assertEqual(run.returncode == 0, accepted)

    def test_every_spec_that_reads_the_console_also_runs_on_development_react(self) -> None:
        """Production React drops the warnings those specs exist to catch."""
        config = (REPO_ROOT / "site/playwright.config.ts").read_text(encoding="utf-8")
        listed = re.search(r"CONSOLE_SPECS =\s*/\((.*)\)\\\.spec\\\.ts\$/;", config)
        e2e = REPO_ROOT / "site/e2e"
        listening = {
            str(spec.relative_to(e2e)).removesuffix(".spec.ts")
            for spec in e2e.rglob("*.spec.ts")
            # These two trees have configurations of their own, on `next dev`.
            if spec.relative_to(e2e).parts[0] not in ("nightly", "visual")
            # The `test` of support/surface-demo fails on any console error.
            and re.search(r"""\.on(?:ce)?\(\s*["'`]console["'`]|waitForEvent\(\s*["'`]console["'`]"""
                          r"""|from ["']\./support/surface-demo["']""",
                          spec.read_text(encoding="utf-8"))
        }
        self.assertEqual(set(listed.group(1).split("|")), listening)

    def test_playwright_selects_the_guard_specs(self) -> None:
        """`npm run test:e2e` proves nothing if the configuration leaves the ratchet out."""
        self.assertTrue((REPO_ROOT / "site/e2e/a11y.spec.ts").is_file())
        self.assertTrue((REPO_ROOT / "site/e2e/support/foundation.smoke.spec.ts").is_file())
        for (package, script) in (("site", "test:e2e"), ("gui/e2e-playwright", "test")):
            with self.subTest(package=package):
                manifest = json.loads((REPO_ROOT / package / "package.json").read_text())
                self.assertEqual(manifest["scripts"][script], "playwright test")
                config = (REPO_ROOT / package / "playwright.config.ts").read_text(encoding="utf-8")
                # The projects after this spread exist only in the nightly and visual lanes.
                config = config.split("...(SPARQ_NIGHTLY_A11Y")[0]
                self.assertEqual(
                    re.findall(
                        r"^\s*((?:testDir|testIgnore|testMatch|grep|grepInvert):.*)$", config, re.M
                    ),
                    SELECTION[package],
                )

    def test_grep_gates_fail_from_any_directory(self) -> None:
        """A gate that greps relative to the caller's directory finds no files and passes."""
        for gate, planted in (
            ("site/e2e/support/no-timeout-gate.sh", "a.spec.ts"),
            ("gui/e2e/support/no-sleep-gate.sh", "a.mjs"),
            ("gui/e2e-playwright/support/no-timeout-gate.sh", "specs/a.spec.ts"),
        ):
            with self.subTest(gate=gate), tempfile.TemporaryDirectory() as tmp:
                harness = Path(tmp) / "harness"
                script = harness / "support" / Path(gate).name
                (harness / planted).parent.mkdir(parents=True)
                script.parent.mkdir()
                script.write_bytes((REPO_ROOT / gate).read_bytes())
                run = lambda: subprocess.run(["bash", script], cwd=tmp, capture_output=True)
                (harness / planted).write_text("await done;\n")
                self.assertEqual(run().returncode, 0)
                (harness / planted).write_text("await page.waitForTimeout(5);\n")
                self.assertEqual(run().returncode, 1)


class TestCheckerSeesEveryJob(unittest.TestCase):
    def test_inline_grep_gate_needs_a_written_waiver(self) -> None:
        workflow = "deploy-terraform-lint.yml"
        name = "secret-literal grep (advisory)"
        jobs = {k: v for k, v in checker.load_registry(REPO_ROOT).items()
                if v["workflow"] == workflow}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            workflows = root / ".github" / "workflows"
            workflows.mkdir(parents=True)
            (workflows / workflow).write_bytes((WORKFLOWS / workflow).read_bytes())
            registry = root / ".github" / "advisory-registry.json"
            registry.write_text(json.dumps({"jobs": jobs}))
            self.assertEqual(checker.check_workflows(root), [])
            for reason in (None, "  ", True):
                with self.subTest(reason=reason):
                    if reason is None:
                        jobs[name].pop("gate_script_waiver", None)
                    else:
                        jobs[name]["gate_script_waiver"] = reason
                    registry.write_text(json.dumps({"jobs": jobs}))
                    findings = checker.check_workflows(root)
                    self.assertEqual(len(findings), 1, findings)
                    self.assertIn(f"C3: {workflow}: advisory job {name!r}", findings[0])
                    self.assertIn("grep", findings[0])

    def test_grep_assertion_depends_on_the_failure_branch(self) -> None:
        self.assertTrue(checker._grep_assertion("if grep x file; then exit 1; fi"))
        self.assertTrue(checker._grep_assertion("if ! grep -q x file; then exit 2; fi"))
        for run in ("if grep -q x file; then echo found; fi; exit 1",
                    "echo 'if grep x file; then exit 1; fi'", "grep x log || true"):
            with self.subTest(run=run):
                self.assertFalse(checker._grep_assertion(run))
                self.assertEqual(checker.find_gate_scripts_in_block("  - run: " + run), [])

    def test_parse_jobs_agrees_with_a_yaml_parser(self) -> None:
        """`parse_jobs` is regex-based; a spelling it cannot read would hide the job."""
        parsed = {
            (path.name, job["id"]): job["name"]
            for path in sorted(WORKFLOWS.glob("*.y*ml"))
            for job in checker.parse_jobs(path.read_text(encoding="utf-8"))
        }
        self.assertEqual(
            parsed, {key: job.get("name", key[1]) for key, job in live_jobs().items()}
        )

    def test_a_declared_name_belongs_to_one_job(self) -> None:
        """A declaration applies by display name, so a second job of that name would share it."""
        names = collections.Counter(job.get("name", key[1]) for key, job in live_jobs().items())
        shared = [name for name in checker.load_registry(REPO_ROOT) if names[name] != 1]
        self.assertEqual(shared, [])

    def test_check_workflows_applies_every_direction(self) -> None:
        """The production entry point, not only the helpers the self-test calls."""
        entry = dict.fromkeys(checker.REQUIRED_FIELDS, "x") | {"workflow": "a.yml"}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".github" / "workflows").mkdir(parents=True)
            (root / ".github" / "workflows" / "a.yml").write_text(
                "jobs:\n"
                "  undeclared:\n    name: one (advisory)\n"
                "  alias:\n    name: two (advisory)\n    steps:\n      - run: npm run check\n"
            )
            (root / "package.json").write_text('{"scripts": {"check": "bash no-sleep-gate.sh"}}')
            (root / ".github" / "advisory-registry.json").write_text(
                json.dumps(
                    {"jobs": {
                        "two (advisory)": entry | {"job_id": "alias"},
                        "gone (advisory)": entry | {"job_id": "gone"},
                    }}
                )
            )
            directions = [offence[:2] for offence in checker.check_workflows(root)]
            with contextlib.redirect_stdout(io.StringIO()) as out:
                self.assertEqual(checker.main(["--root", tmp]), 1)
            for direction in ("C2: a.yml", "C3: a.yml", "C4: "):
                self.assertIn(f"\n  {direction}", out.getvalue())
        self.assertEqual(directions, ["C2", "C3", "C4"])


if __name__ == "__main__":
    unittest.main()
