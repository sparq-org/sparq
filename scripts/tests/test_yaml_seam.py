"""The PyYAML skip in _yaml_seam.py is LOCAL-ONLY (#5820).

A stub `yaml` module that raises ImportError stands in for a missing PyYAML.
"""
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
PROBE = (
    "import sys; sys.path.insert(0, {here!r})\n"
    "from _yaml_seam import yaml_or_local_skip\n"
    "yaml = yaml_or_local_skip()\n"
    "print('LOADED')\n"
)


def _run(extra_env: dict, probe: str = PROBE, *, suite=None) -> subprocess.CompletedProcess:
    with tempfile.TemporaryDirectory() as d:
        (pathlib.Path(d) / "yaml.py").write_text("raise ImportError('simulated: no yaml')\n")
        env = {k: v for k, v in os.environ.items() if k not in ("CI", "GITHUB_ACTIONS")}
        env.update(extra_env, PYTHONPATH=d)
        args = suite or ["-c", probe.format(here=str(HERE))]
        return subprocess.run(
            [sys.executable, *args],
            env=env, capture_output=True, text=True,
        )


class YamlSeamIsLocalOnly(unittest.TestCase):
    def test_mixed_suites_still_run_their_plain_tests_without_yaml(self):
        for suite, plain, workflow in (
            ("test_preflight", "GuardShapeDetection.test_private_rust_fn_is_not_a_surface",
             "TheYamlSeamIsGating"),
            ("test_main_health", "Wiring.test_the_script_never_writes",
             "Wiring.test_a_dispatch_runs_every_job_that_no_event_or_input_reserves"),
        ):
            with self.subTest(suite=suite):
                args = [HERE / f"{suite}.py", "-v", plain, workflow]
                local = _run({}, suite=args)
                self.assertEqual(local.returncode, 0, local.stderr)
                self.assertIn("PyYAML is not installed", local.stderr)
                self.assertIn("skipped=1", local.stderr)
                self.assertRegex(local.stderr, plain.split(".")[-1] + r" .* ok")
                ci = _run({"CI": "true"}, suite=args)
                self.assertNotEqual(ci.returncode, 0)
                self.assertIn("ImportError: simulated: no yaml", ci.stderr)

    def test_one_class_can_skip_while_the_rest_of_the_file_runs(self):
        probe = (
            "import sys, unittest; sys.path.insert(0, {here!r})\n"
            "from _yaml_seam import yaml_or_local_skip\n"
            "class Seam(unittest.TestCase):\n"
            "    @classmethod\n"
            "    def setUpClass(cls): yaml_or_local_skip(whole_file=False)\n"
            "    def test_seam(self): pass\n"
            "class Rest(unittest.TestCase):\n"
            "    def test_rest(self): pass\n"
            "unittest.main()\n"
        )
        r = _run({}, probe)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("Ran 1 test", r.stderr)
        self.assertIn("skipped=1", r.stderr)
        self.assertNotEqual(_run({"CI": "true"}, probe).returncode, 0)

    def test_local_run_skips_loudly(self):
        r = _run({})
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("SKIPPED", r.stderr)
        self.assertNotIn("LOADED", r.stdout)

    def test_ci_run_hard_fails(self):
        for var in ("CI", "GITHUB_ACTIONS"):
            r = _run({var: "true"})
            self.assertNotEqual(r.returncode, 0, var)
            self.assertIn("ImportError", r.stderr)


if __name__ == "__main__":
    unittest.main()
