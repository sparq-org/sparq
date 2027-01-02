#!/usr/bin/env python3
"""Research grade and not externally audited. Package execution contracts."""
from copy import deepcopy
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import re
from unittest.mock import patch

from _workflow_trigger_paths import suite_paths
from _yaml_seam import yaml_or_local_skip

yaml = yaml_or_local_skip()
ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("package_gate", ROOT / "scripts/check-zk-toolchain-gate.py")
gate = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = gate
spec.loader.exec_module(gate)


class PackageExecution(unittest.TestCase):
    def setUp(self):
        self.doc = yaml.safe_load((ROOT / gate.WORKFLOW_REL).read_text())

    def test_package_bridge_is_required_and_fail_closed(self):
        self.assertEqual(gate.check_query_workflow(ROOT, self.doc), [])
        for change in ("job", "ledger", "bridge", "offline", "verifier", "condition", "admission", "swallow", "tools", "shell"):
            with self.subTest(change=change):
                doc = deepcopy(self.doc)
                job = doc["jobs"]["query-package"]
                if change == "job":
                    del doc["jobs"]["query-package"]
                elif change == "ledger":
                    del job["env"][gate.LEDGER_ENV]
                elif change == "bridge":
                    job["steps"] = [s for s in job["steps"] if s.get("name") != "Build and exercise the split query prover package offline"]
                elif change == "offline":
                    step = next(s for s in job["steps"] if s.get("name") == "Build and exercise the split query prover package offline")
                    step["run"] = step["run"].replace("python3 js/zk-query/scripts/offline.py ", "")
                elif change == "verifier":
                    job["steps"].pop()
                elif change == "condition":
                    job["steps"][-1]["if"] = "false"
                elif change == "admission":
                    job["if"] = "false"
                elif change == "swallow":
                    job["continue-on-error"] = True
                elif change == "tools":
                    job["steps"] = [s for s in job["steps"] if s.get("uses") != "./.github/actions/noir-toolchain"]
                elif change == "shell":
                    job["steps"][-1]["shell"] = "python"
                self.assertTrue(any(f.where == "query-package" for f in gate.check_query_workflow(ROOT, doc)))

    def test_bridge_runs_every_live_contract_file(self):
        package = ROOT / "js/zk-query"
        live = {str(path.relative_to(package)) for pattern in ("test/*.live.js", "scripts/*-live.mjs", "scripts/live-tests.mjs")
                for path in package.glob(pattern)}
        bridge = (ROOT / "crates/sparq-zk-query-wasm/tests/live.rs").read_text()
        listed = re.findall(r'"((?:scripts|test)/[^"]+)"', bridge)
        self.assertEqual(sorted(listed), sorted(live))
        self.assertIn("[&PROOFS[..], &AGREEMENT[..]]", bridge)

    def test_package_ledger_partitions_the_complete_inventory(self):
        trees = gate.collect(ROOT)
        self.assertEqual(trees.findings, [])
        sites, findings = gate.inventory(trees)
        self.assertEqual(findings, [])
        all_keys = gate.profile_keys(ROOT, sites, "all")
        package = gate.profile_keys(ROOT, sites, "query-package")
        estate = gate.profile_keys(ROOT, sites, "estate")
        query = gate.profile_keys(ROOT, sites, "query-full")
        self.assertTrue(package)
        self.assertTrue(all(key.startswith("crates/sparq-zk-query-wasm/") for key in package))
        self.assertFalse(package & estate)
        self.assertFalse(package & query)
        self.assertEqual(all_keys, package | estate | query)

    def test_package_paths_and_catalogue_cache_survive_workflow_merges(self):
        events = self.doc.get("on", self.doc.get(True))
        required = {"crates/sparq-zk-query-wasm/**", "js/zk-query/**", "js/zk-shared/**"}
        # query-package is post-merge, so ci/post-merge.toml must list its inputs;
        # the narrower pull_request leg starts forge-suite alone and must NOT list them.
        self.assertLessEqual(required, set(suite_paths("zk-toolchain.yml")))
        self.assertEqual(required & set(events["pull_request"]["paths"]),
                         {"crates/sparq-zk-query-wasm/**"})
        detection = next(s for s in self.doc["jobs"]["forge-suite"]["steps"] if s.get("id") == "changes")["run"]
        expression = re.search(r"'(\^\([^\n]+)'", detection).group(1)
        for path in ("crates/sparq-zk-query-wasm/src/lib.rs", "js/zk-query/index.js", "js/zk-shared/runtime.mjs"):
            self.assertRegex(path, expression)
        steps = self.doc["jobs"]["query-package"]["steps"]
        cache = next(s for s in steps if s.get("name") == "Cache native query catalogue compilations")
        self.assertEqual(cache["with"]["path"], "/tmp/sparq-query-catalogue")
        self.assertIn("js/zk-query/assets/catalogue.json", cache["with"]["key"])

    def test_cache_trial_isolates_both_restores_without_skipping_contracts(self):
        job = self.doc["jobs"]["query-package"]
        self.assertEqual(job["env"]["QUERY_CACHE_SCOPE"],
                         "${{ inputs.query_cache_trial && github.sha || 'shared' }}")
        self.assertEqual(job["env"]["SPARQ_QUERY_PIPELINE"], "1")
        steps = {step.get("name"): step for step in job["steps"]}
        for name in ("Cache native query catalogue compilations", "Restore query compiler agreement"):
            cache = steps[name]["with"]
            prefix = cache["restore-keys"].strip()
            self.assertIn("${{ env.QUERY_CACHE_SCOPE }}", prefix)
            self.assertNotIn("\n", prefix)
            self.assertTrue(cache["key"].startswith(prefix))
        self.assertIn("toolchain.pins.json", steps["Cache native query catalogue compilations"]["with"]["restore-keys"])
        self.assertEqual(gate.check_query_workflow(ROOT, self.doc), [])

    def test_collect_only_the_current_run_and_attempt(self):
        spec = importlib.util.spec_from_file_location("collector", ROOT / "js/zk-query/scripts/ci-collect.py")
        collector = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(collector)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            def download(argv, **_):
                self.assertEqual(argv[:4], ["gh", "run", "download", "101"])
                stage = Path(argv[-1])
                stage.mkdir()
                (stage / "entry.json").write_text(argv[5])

            with (patch.object(collector.time, "sleep"),
                  patch.object(collector.subprocess, "check_output", side_effect=[
                      '["query-programs-other-2-0","query-programs-abc-1-1","query-programs-abc-2-0"]',
                      '["query-programs-abc-2-1","query-live-abc-2"]',
                      '[["abc","success"]]',
                  ]) as listing, patch.object(collector.subprocess, "run", side_effect=download)):
                collector.collect(root, "101", "2", "abc")
            self.assertEqual(listing.call_count, 3)
            self.assertIn('runs/101/attempts/2/jobs', listing.call_args.args[0][2])
            self.assertEqual((root / 'query-incoming/live/entry.json').read_text(), 'query-live-abc-2')
            for stripe in ("0", "1"):
                self.assertEqual((root / "query-incoming" / stripe / "entry.json").read_text(),
                                 f"query-programs-abc-2-{stripe}")

    def test_live_work_independent_of_cache_scope_and_plan_hint(self):
        owner = self.doc["jobs"]["query-package"]
        helper = self.doc["jobs"]["query-precompute"]
        collect = next(s for s in owner["steps"] if "ci-collect.py" in s.get("run", ""))
        self.assertEqual(collect["if"], "github.event_name == 'workflow_dispatch' && !inputs.full_query_proofs")
        steps = helper["steps"]
        live = next(i for i, s in enumerate(steps) if "ci-precompute.mjs live" in s.get("run", ""))
        self.assertEqual(steps[live]["if"], "matrix.stripe == 0 || steps.plan.outputs.warm == 'false'")
        self.assertIn('if [[ "$STRIPE" == 0 ]]', steps[live]["run"])
        self.assertIn('offline.py node js/zk-query/scripts/ci-precompute.mjs live', steps[live]["run"])
        self.assertEqual(steps[live + 1]["if"], "matrix.stripe == 0")
        self.assertEqual(steps[live + 1]["with"]["path"], "${{ runner.temp }}/query-live/receipt.json")
        self.assertEqual(steps[live + 2]["if"], "steps.plan.outputs.warm == 'false'")
        self.assertIn('ci-precompute.mjs "$STRIPE"', steps[live + 2]["run"])
        self.assertEqual(helper["timeout-minutes"], 90)

    def test_live_requires_matching_successful_helper(self):
        spec = importlib.util.spec_from_file_location("collector", ROOT / "js/zk-query/scripts/ci-collect.py")
        collector = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(collector)
        with tempfile.TemporaryDirectory() as tmp:
            with (patch.object(collector.time, "sleep"),
                  patch.object(collector.subprocess, "check_output", side_effect=[
                      '["query-live-abc-1","query-programs-abc-2-0"]',
                      '["query-live-abc-2"]', '[["other","success"]]',
                      '["query-live-abc-2"]', '[["abc","failure"]]',
                      '["query-live-abc-2"]', '[["abc",null]]',
                      OSError("unavailable"),
                  ]) as listing, patch.object(collector.subprocess, "run") as download):
                collector.collect(Path(tmp), "101", "2", "abc", warm=True)
            download.assert_not_called()
            self.assertEqual(listing.call_count, 8)

    def test_agreement_cache_saves_completed_entries_after_live_failure(self):
        steps = self.doc["jobs"]["query-package"]["steps"]
        cache = next(s for s in steps if s.get("name") == "Cache native query catalogue compilations")
        pin = cache["uses"].split("@", 1)[1]
        restore = next(s for s in steps if s.get("uses") == f"actions/cache/restore@{pin}")
        live = next(s for s in steps if s.get("name") == "Build and exercise the split query prover package offline")
        entries = next(s for s in steps if s.get("id") == "query-agreement-entries")
        save = next(s for s in steps if s.get("uses") == f"actions/cache/save@{pin}")
        plan = next(s for s in steps if s.get("id") == "plan")
        receiver = next(s for s in steps if "ci-collect.py" in s.get("run", ""))
        self.assertEqual(steps[-7:], [restore, plan, receiver, live, entries, save, steps[-1]])
        helpers = self.doc["jobs"]["query-precompute"]
        self.assertIn("workflow_dispatch", helpers["if"])
        self.assertEqual(helpers["strategy"]["max-parallel"], 2)
        self.assertEqual([row["stripe"] for row in helpers["strategy"]["matrix"]["include"]], [0, 1])
        self.assertIn(restore, helpers["steps"])
        self.assertNotIn(gate.LEDGER_ENV, helpers["env"])
        self.assertNotIn("GH_TOKEN", live["run"])
        self.assertEqual(steps[-1]["name"], "Verify query package ledger")
        self.assertNotIn("continue-on-error", live)
        self.assertEqual(entries.get("if"), "${{ !cancelled() }}")
        self.assertEqual(save.get("if"), "${{ !cancelled() && steps.query-agreement-entries.outputs.present == 'true' }}")
        self.assertEqual(restore["with"]["path"], "${{ runner.temp }}/query-package-agreement")
        self.assertEqual(save["with"], {
            "path": restore["with"]["path"],
            "key": "${{ steps." + restore["id"] + ".outputs.cache-primary-key }}",
        })
        prefix = restore["with"]["restore-keys"].strip()
        self.assertEqual(restore["with"]["key"], prefix + "${{ github.run_id }}-${{ github.run_attempt }}")
        for name in ("scripts/compiler-agreement.mjs", "scripts/compiler-agreement-case.mjs", "package-lock.json"):
            self.assertIn(f"'js/zk-query/{name}'", prefix)
        self.assertIn('export SPARQ_QUERY_AGREEMENT_CACHE="$RUNNER_TEMP/query-package-agreement"', live["run"].splitlines())

        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp) / "query-package-agreement"
            output = Path(tmp) / "output"
            env = {**os.environ, "RUNNER_TEMP": tmp, "GITHUB_OUTPUT": str(output)}
            for state in ("absent", "temporary file", "completed entry"):
                with self.subTest(state=state):
                    if state == "temporary file":
                        directory.mkdir()
                        (directory / "program.tmp").touch()
                    if state == "completed entry":
                        (directory / "program.json").write_text("{}")
                    subprocess.run(["bash", "-e", "-c", entries["run"]], env=env, check=True)
                    if state == "completed entry":
                        self.assertEqual(output.read_text(), "present=true\n")
                    else:
                        self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
