#!/usr/bin/env python3
"""A release tag may only be cut from a commit whose full suites on main are green.

Only `ci-fast` gates a merge, so the heavy suites run after it. The tag is the last place
the full suites can still be insisted on, and there are exactly two places a release can
start: release-plz.yml's tag job and release.yml's `setup` job (a hand-pushed `v*` tag).
Both must run scripts/main_health.py --commit, unconditionally.

This file parses the two workflows STRUCTURALLY, so `if: false`, `continue-on-error: true`,
`|| true` and a move past the step that acts on the answer each fail here — a substring
assertion would pass all four. The gate's own decisions are unit-tested with fixtures in
scripts/tests/test_main_health.py.

Run: python3 scripts/tests/test_release_green_main.py
"""
from __future__ import annotations

from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "scripts" / "tests")]
import main_health  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()
WORKFLOWS = ROOT / ".github" / "workflows"
GATE = "python3 scripts/main_health.py"
# (workflow, job id, the step whose side effect the gate must precede)
ENTRY_POINTS = (
    ("release-plz.yml", "release-plz-release", "Run release-plz (create v<version> tag"),
    ("release.yml", "setup", None),
)


def job_of(workflow: str, job_id: str) -> dict:
    doc = yaml.safe_load((WORKFLOWS / workflow).read_text(encoding="utf-8"))
    return doc["jobs"][job_id]


def gate_step(workflow: str, job_id: str) -> dict:
    return next(s for s in job_of(workflow, job_id)["steps"]
                if GATE in str(s.get("run", "")))


class ReleaseGate(unittest.TestCase):
    def test_both_release_entry_points_run_the_gate_unconditionally(self):
        for workflow, job_id, _ in ENTRY_POINTS:
            with self.subTest(workflow=workflow):
                job = job_of(workflow, job_id)
                steps = [s for s in job["steps"] if GATE in str(s.get("run", ""))]
                self.assertEqual(len(steps), 1, f"{workflow} {job_id} must run the gate once")
                step = steps[0]
                # It must ask about a commit. Without `--commit` the script reports main's
                # health, which is a different question and exits 0 far more often.
                self.assertIn("--commit", step["run"], workflow)
                # No escape hatch: a skipped or tolerated gate is no gate.
                self.assertNotIn("if", step, workflow)
                self.assertNotIn("continue-on-error", step, workflow)
                self.assertNotIn("continue-on-error", job, workflow)
                self.assertNotIn("||", step["run"], workflow)
                self.assertNotIn("|| true", str(job), workflow)
                # The job itself may be repository-scoped, never event- or input-scoped.
                self.assertIn(job.get("if", "github.repository == 'sparq-org/sparq'"),
                              ("github.repository == 'sparq-org/sparq'",), workflow)

    def test_the_gate_runs_before_the_step_that_cuts_the_tag(self):
        for workflow, job_id, side_effect in ENTRY_POINTS:
            if side_effect is None:
                continue
            with self.subTest(workflow=workflow):
                names = [str(s.get("name", s.get("uses", ""))) for s in job_of(workflow, job_id)["steps"]]
                runs = [str(s.get("run", "")) for s in job_of(workflow, job_id)["steps"]]
                gate = next(i for i, run in enumerate(runs) if GATE in run)
                acts = next(i for i, name in enumerate(names) if name.startswith(side_effect))
                self.assertLess(gate, acts, f"{workflow}: the gate must precede {side_effect!r}")

    def test_every_other_release_job_waits_on_the_gate(self):
        # release.yml puts the gate in `setup` precisely because every other job needs it,
        # directly or transitively: a separate job would SKIP its dependents instead.
        doc = yaml.safe_load((WORKFLOWS / "release.yml").read_text(encoding="utf-8"))
        jobs = doc["jobs"]
        self.assertIn(GATE, str(jobs["setup"]))
        reaching = {"setup"}
        for _ in range(len(jobs)):
            for name, job in jobs.items():
                needs = job.get("needs", [])
                needs = [needs] if isinstance(needs, str) else needs
                if reaching & set(needs):
                    reaching.add(name)
        self.assertEqual(set(jobs) - reaching, set(), "a release job that the gate cannot stop")

    def test_the_gate_reads_the_actions_api_with_a_token(self):
        for workflow, job_id, _ in ENTRY_POINTS:
            with self.subTest(workflow=workflow):
                job = job_of(workflow, job_id)
                self.assertEqual(job["permissions"].get("actions"), "read", workflow)
                self.assertEqual(gate_step(workflow, job_id)["env"]["GH_TOKEN"],
                                 "${{ github.token }}")

    def test_release_plz_runs_the_gate_before_it_detaches_to_the_tag_target(self):
        # The tag target is an older commit whose tree need not contain this script at all,
        # so a gate run from the detached target is `No such file or directory` — which on
        # that job is no gate. The commit judged is an argument; the judge is this push's.
        steps = job_of("release-plz.yml", "release-plz-release")["steps"]
        runs = [str(s.get("run", "")) for s in steps]
        gate = next(i for i, run in enumerate(runs) if GATE in run)
        detach = next(i for i, run in enumerate(runs) if "git checkout --detach" in run)
        self.assertLess(gate, detach, "the gate must run before the detach")
        # And it must judge the target, not whatever HEAD happens to be.
        target = next(i for i, step in enumerate(steps)
                      if str(step.get("id")) == "target")
        self.assertLess(target, gate)
        self.assertIn("steps.target.outputs.sha", runs[gate])
        self.assertNotIn("git rev-parse HEAD", runs[gate])

    def test_only_release_plz_takes_the_already_tagged_exit(self):
        # release-plz's tag job runs on EVERY push to main, so between versions it must
        # exit 0 with an explanation; the script decides that, not a step `if:`.
        self.assertIn("--release-plz", gate_step("release-plz.yml", "release-plz-release")["run"])
        # release.yml runs because a `v*` tag was pushed: there is always something to check.
        self.assertNotIn("--release-plz", gate_step("release.yml", "setup")["run"])

    def test_the_gate_covers_every_suite_by_default(self):
        # No --workflow narrowing at either entry point: the default is every suite.
        for workflow, job_id, _ in ENTRY_POINTS:
            with self.subTest(workflow=workflow):
                self.assertNotIn("--workflow", gate_step(workflow, job_id)["run"], workflow)
        self.assertIn("zk-toolchain.yml", main_health.SUITES)
        self.assertIn("zk-exact-engine.yml", main_health.SUITES)
        self.assertIn("zk-exact-evaluator.yml", main_health.SUITES)
        # The required check's suite after the merge. ci-fast.yml itself runs on pull
        # requests and in the merge queue only, so it has no run on main to read.
        self.assertIn("ci-main.yml", main_health.SUITES)
        self.assertNotIn("ci-fast.yml", main_health.SUITES)


if __name__ == "__main__":
    unittest.main()
