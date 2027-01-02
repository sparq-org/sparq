#!/usr/bin/env python3
# issue #4559 (bead sq-jxeqz) — the NAMED wiring + invariant test for the bench
# HARD-ZONE gate (scripts/bench_hardzone.py).
#
# WHY THIS EXISTS. Two independent failures met in #4559:
#
#   1. The gate FAILED main for achieving a PERFECT result. `vectors_hnsw_recall_at10` is a
#      recall DEFICIT (bench/vector/README.md), so 0 is its optimum — and the gate routed that
#      to a fail-closed `invalid`. 15 of the last 60 Benchmarks runs on main failed, 100% on
#      that one step.
#   2. NOTHING CAUGHT IT BEFORE MERGE. `bench_hardzone.py --self-test` ran ONLY inside
#      bench.yml's "Hard zone" step, which is guarded to main pushes — so the gate's own logic
#      was never exercised on a PR. A regression in the regression gate could only be
#      discovered by reddening main after merge. The YAML seam is where vacuity lives: a check
#      that does not execute in the gating matrix is not a check.
#
# Every assertion below is a MUTATION anchor:
#
#   TestSelfTestRunsOnPullRequests — delete the docs-quality step (or its `run:` call site)
#                       => the hard-zone gate's self-test checks stop gating a PR => RED.
#   TestSelfAnchoring — delete THIS test's own step => RED (the wiring test must itself be
#                       wired, or the regress just moves up one level).
#   TestBenchLaneNotSilenced — add `|| true` / `continue-on-error` / `set +e`, or drop the
#                       real gate invocation, in the bench.yml Hard zone step => RED.
#   TestPublishOrderIsTheAntiLaunderingGuard — move the gate AFTER the Store step, or make
#                       Store `if: always()` => RED. This is the guard that stops a REJECTED
#                       regression being published into the very median that judges it.
#   TestOptimumIsNeverARegression — a behaviour anchor executed against the real module, so
#                       deleting the in-script self-test section does not leave zero coverage
#                       of the defect this issue is about.
#
# Run:  python3 scripts/tests/test_bench_hardzone_wiring.py

from __future__ import annotations

import importlib.util
import json
import os
import re
import shlex
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import sys

# #5820: local runs without PyYAML skip this module instead of erroring; CI still
# hard-fails on a missing PyYAML (see scripts/tests/_yaml_seam.py).
sys.path.insert(0, str(Path(__file__).resolve().parent))
import _side_checks  # noqa: E402
from _yaml_seam import yaml_or_local_skip  # noqa: E402

yaml = yaml_or_local_skip()

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
GATE_PY = REPO_ROOT / "scripts" / "bench_hardzone.py"
BENCH_YML = REPO_ROOT / ".github" / "workflows" / "bench.yml"
DOCS_QUALITY_YML = REPO_ROOT / ".github" / "workflows" / "docs-quality.yml"

SELF_TEST_CALL = re.compile(r"python3\s+scripts/bench_hardzone\.py\s+--self-test")


def _load(path: Path) -> dict:
    return yaml.safe_load(path.read_text(encoding="utf-8"))


def _steps(doc: dict, job: str) -> list[dict]:
    return doc["jobs"][job].get("steps", [])


def _runs(steps: list[dict]) -> str:
    return "\n".join(s.get("run", "") for s in steps if isinstance(s.get("run"), str))


def _load_gate_module():
    spec = importlib.util.spec_from_file_location("bench_hardzone", GATE_PY)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class TestSelfTestRunsOnPullRequests(unittest.TestCase):
    """The gate's own logic must be exercised in the PR-gating matrix, not only on main."""

    def setUp(self):
        self.doc = _load(DOCS_QUALITY_YML)
        self.steps = _steps(self.doc, "quick-gates")

    def test_self_test_call_site_present(self):
        """MUTANT: delete the step or its `run:` line => the checks stop gating a PR."""
        self.assertRegex(
            _runs(self.steps), SELF_TEST_CALL,
            "docs-quality `quick-gates` must run `python3 scripts/bench_hardzone.py "
            "--self-test`. Without it the hard-zone gate's logic is only ever executed by "
            "bench.yml's main-push-guarded step, so a regression in the regression gate can "
            "only be found by reddening main after merge (issue #4559).",
        )

    def test_it_runs_whenever_a_ci_script_or_workflow_changes(self):
        """MUTANT: an `if:` on the step, or a `# needs:` without the scripts => RED."""
        self.assertIn("tools", _side_checks.needs_of(
            "python3 scripts/bench_hardzone.py --self-test", self.doc))

    def test_job_is_not_conditioned_away(self):
        """MUTANT: add a job-level `if:` that skips quick-gates => RED."""
        self.assertNotIn(
            "if", self.doc["jobs"]["quick-gates"],
            "quick-gates must not carry a job-level `if:` — a skipped job reports neutral, "
            "and every self-test it hosts stops gating at once",
        )

    def test_runs_in_the_required_matrix(self):
        """MUTANT: drop pull_request / merge_group => the gate stops guarding merges."""
        triggers = self.doc.get("on", self.doc.get(True))
        self.assertIsNotNone(triggers, "docs-quality must declare triggers")
        for needed in ("pull_request", "merge_group"):
            self.assertIn(
                needed, triggers,
                f"docs-quality must trigger on {needed} — `ci-summary / gate` polls the "
                "check-runs that exist on the ref, so a lane absent there is not a gate",
            )


class TestSelfAnchoring(unittest.TestCase):
    """A wiring test that is not itself wired just moves the vacuity up one level."""

    def test_this_test_runs_in_quick_gates(self):
        """MUTANT: delete THIS test's own command from docs-quality => RED."""
        self.assertIn("tools", _side_checks.needs_of(
            "python3 scripts/tests/test_bench_hardzone_wiring.py", _load(DOCS_QUALITY_YML)))


class TestBenchLaneNotSilenced(unittest.TestCase):
    """The main-push hard gate must stay a HARD gate."""

    def setUp(self):
        self.doc = _load(BENCH_YML)
        self.steps = _steps(self.doc, "bench")
        self.gate = next(s for s in self.steps
                         if "Hard zone" in (s.get("name") or ""))

    def test_gate_step_still_invokes_the_real_gate(self):
        """MUTANT: drop the real invocation and leave only --self-test => RED."""
        run = self.gate.get("run", "")
        self.assertRegex(run, SELF_TEST_CALL,
                         "the bench lane must still self-test before trusting the gate")
        self.assertRegex(
            run, r"scripts/bench_hardzone\.py\s*\\?\s*\n?\s*--results",
            "the bench lane must still run the gate over the real bench-results.json — a "
            "self-test-only step verifies the logic and gates nothing",
        )

    def test_no_exit_zero_swallow(self):
        """MUTANT: add `|| true` / `set +e` / `continue-on-error` => RED.

        An exit-zero swallow discards an already-earned hard failure; this repo has had three
        separate incidents of exactly that, and #4547 exists to catch the class repo-wide.
        """
        run = self.gate.get("run", "")
        self.assertIn("set -euo pipefail", run,
                      "the hard-zone step must keep `set -euo pipefail`")
        for banned in ("|| true", "set +e", "|| :"):
            self.assertNotIn(banned, run,
                             f"the hard-zone step must never swallow a failure with {banned!r}")
        self.assertNotIn(
            "continue-on-error", self.gate,
            "the hard-zone step must never be continue-on-error — a benchmark gate that "
            "cannot fail is worse than one that fails spuriously",
        )


class TestPublishOrderIsTheAntiLaunderingGuard(unittest.TestCase):
    """The gate runs BEFORE Store, and Store must stay skippable by a gate failure.

    This encodes the deliberate decision NOT to publish a failing run's measurements
    (#4559). Store auto-pushes this run's point into the benchmark-data history; if a
    failing run published, a REJECTED regression would enter the very history the gate
    computes its median from, and after a few red runs the regression would BECOME the
    baseline — silently raising the floor for everyone. The self-perpetuating red that
    motivated #4559 is instead broken at the source: the provably-non-regressing cases now
    PASS, so they publish through the ordinary path and the median rebases normally.
    """

    def setUp(self):
        self.steps = _steps(_load(BENCH_YML), "bench")
        self.names = [s.get("name") or "" for s in self.steps]

    def _index(self, needle: str) -> int:
        for i, n in enumerate(self.names):
            if needle in n:
                return i
        self.fail(f"no step named like {needle!r} in the bench job")

    def test_gate_precedes_store(self):
        """MUTANT: move the Store step above the Hard zone step => RED."""
        self.assertLess(
            self._index("Hard zone"), self._index("Store + compare against history"),
            "the hard-zone gate MUST run before the Store step: Store auto-pushes this run's "
            "point into benchmark-data, so gating afterwards would publish a rejected "
            "regression and let it rebase the median that judges it",
        )

    def test_store_does_not_run_when_the_gate_failed(self):
        """MUTANT: add `if: always()` to Store => RED (it would publish a rejected run)."""
        store = self.steps[self._index("Store + compare against history")]
        cond = str(store.get("if", ""))
        self.assertNotIn(
            "always()", cond,
            "the Store step must NOT be `if: always()` — that would publish the measurements "
            "of a run the hard zone just rejected, rebasing the median toward the regression",
        )

    def test_the_ordering_rationale_is_documented_at_the_seam(self):
        """MUTANT: delete the ORDERING comment => the next editor reorders it innocently."""
        text = BENCH_YML.read_text(encoding="utf-8")
        self.assertIn(
            "ORDERING", text,
            "the deliberate gate-before-Store ordering must stay documented in bench.yml",
        )


class TestOptimumIsNeverARegression(unittest.TestCase):
    """Behaviour anchor for the #4559 defect, independent of the in-script self-test."""

    @classmethod
    def setUpClass(cls):
        cls.hz = _load_gate_module()

    def _hist(self, name, unit, values):
        return self.hz.history_values([
            {"date": i, "benches": [{"name": name, "value": v, "unit": unit}]}
            for i, v in enumerate(values)
        ])

    def test_recall_deficit_at_zero_passes(self):
        """MUTANT: route the optimum-side zero boundary back to `invalid` => RED.

        The live failure: run 30279965305 @ cb0c6739c7 reported
        `vectors_hnsw_recall_at10: zero-boundary change (current 0 vs median 2)`.
        A deficit of 0 is recall@10 = 1.000 — the best value the metric can take.
        """
        hist = self._hist("vectors_hnsw_recall_at10", "milli", [1, 1, 2, 2, 2])
        code, rep = self.hz.evaluate(
            [{"name": "vectors_hnsw_recall_at10", "value": 0, "unit": "milli"}], hist)
        self.assertEqual(code, 0, f"a perfect recall deficit must not fail: {rep['invalid']}")
        self.assertEqual(rep["invalid"], [])
        self.assertEqual([n for n, _c, _m, _u in rep["improved_to_zero"]],
                         ["vectors_hnsw_recall_at10"])

    def test_noise_floor_is_reachable_at_zero(self):
        """MUTANT: compute floor_exempt after a zero-boundary `continue` => RED."""
        hist = self._hist("vectors_hnsw_recall_at10", "milli", [1, 1, 2, 2, 2])
        _code, rep = self.hz.evaluate(
            [{"name": "vectors_hnsw_recall_at10", "value": 0, "unit": "milli"}], hist)
        self.assertEqual([r[0] for r in rep["floor_exempt"]], ["vectors_hnsw_recall_at10"],
                         "the `milli` noise floor was added for this metric and must be "
                         "reachable at its optimum, not skipped by an early `continue`")

    def test_one_quantization_tick_is_not_a_regression(self):
        """MUTANT: delete RESOLUTION_QUANTA['s'] => RED.

        `sameas_size32_closure_s` is scraped from a `{:.3}s` print, so one tick is 1 ms and
        0.001 -> 0.002 is exactly the inclusive 2.0x threshold with zero margin.
        """
        hist = self._hist("sameas_size32_closure_s", "s", [0.001] * 5)
        code, rep = self.hz.evaluate(
            [{"name": "sameas_size32_closure_s", "value": 0.002, "unit": "s"}], hist)
        self.assertEqual(code, 0)
        self.assertEqual([r[0] for r in rep["resolution_exempt"]], ["sameas_size32_closure_s"])

    def test_a_genuine_regression_still_reds(self):
        """CONTROL. MUTANT: widen the allowance until this passes => RED.

        The same metric at the value from the real 5.00x incident (run 30235240748) must
        still hard-fail — the resolution allowance is one tick wide, not a silenced metric.
        """
        hist = self._hist("sameas_size32_closure_s", "s", [0.001] * 5)
        code, rep = self.hz.evaluate(
            [{"name": "sameas_size32_closure_s", "value": 0.005, "unit": "s"}], hist)
        self.assertEqual(code, 1, "a 5x move on the same metric must still fail the gate")
        self.assertEqual([r[0] for r in rep["hard"]], ["sameas_size32_closure_s"])

    def test_throughput_collapse_to_zero_still_fails_closed(self):
        """QUANTIFIER DIRECTION. MUTANT: treat every zero as an improvement => RED."""
        hist = self._hist("rsp_x_triples_per_s", "triples_per_s", [1000.0] * 5)
        code, rep = self.hz.evaluate(
            [{"name": "rsp_x_triples_per_s", "value": 0, "unit": "triples_per_s"}], hist)
        self.assertEqual(code, 1, "a throughput collapsing to zero is the PESSIMAL side")
        self.assertEqual(len(rep["invalid"]), 1)


class TestConfirmationPassIsWired(unittest.TestCase):
    """The confirm-by-re-measurement pass must actually be REACHED from the gating YAML.

    The gate-side logic is fully unit-tested by `--self-test`, but a confirmation pass with no
    `--remeasure-cmd` at the call site is a no-op that still reports green: bench_hardzone.py is
    deliberately fail-closed without one, so the omission is INVISIBLE — the gate simply keeps
    reddening main on unreproduced breaches exactly as before. That is the YAML-seam vacuity this
    class exists to prevent.
    """

    def setUp(self):
        self.steps = _steps(_load(BENCH_YML), "bench")
        self.gate = next(s for s in self.steps if "Hard zone" in (s.get("name") or ""))
        first = next(s for s in self.steps if s.get("name") == "Run benchmarks")
        self.full = first["run"].strip()
        self.assertRegex(self.full, r"^bash scripts/ci-bench\.sh [1-9]\d* bench-results\.json$")
        self.command, self.published = self.full.rsplit(" ", 1)

    def invocation(self, step, script):
        # Match the actual invocation, excluding comments and the separate self-test.
        lines = step["run"].replace("\\\n", " ").splitlines()
        commands = [shlex.split(line, comments=True) for line in lines]
        calls = [args for args in commands if args[:2] == ["python3", script]
                 and args[2:] != ["--self-test"]]
        self.assertEqual(len(calls), 1, calls)
        return calls[0]

    def option(self, args, flag):
        # argparse takes the last of repeated options, including --flag=value.
        self.assertEqual([word for word in args if word.split("=", 1)[0] == flag], [flag])
        index = args.index(flag) + 1
        self.assertLess(index, len(args))
        return args[index]

    def test_remeasure_cmd_is_passed_at_the_call_site(self):
        args = self.invocation(self.gate, "scripts/bench_hardzone.py")
        self.assertEqual(self.option(args, "--results"), self.published)
        self.assertEqual(self.option(args, "--remeasure-k"), "1")

    def test_remeasure_actually_reruns_the_benchmark_suite(self):
        """A smaller confirmation workload would silently relieve timing breaches (#5057)."""
        args = self.invocation(self.gate, "scripts/bench_hardzone.py")
        output = self.option(args, "--remeasure-out")
        self.assertEqual(self.option(args, "--remeasure-cmd"), f"{self.command} {output}")

    def test_remeasure_never_overwrites_the_published_results(self):
        args = self.invocation(self.gate, "scripts/bench_hardzone.py")
        output = self.option(args, "--remeasure-out")
        self.assertRegex(output, r"^[\w.-]+\.json$")
        self.assertNotEqual(output, self.published)
        self.assertNotIn(self.published, self.option(args, "--remeasure-cmd"))

    def test_baseline_uses_the_full_scale_and_same_published_history(self):
        args = self.invocation(self.gate, "scripts/bench_hardzone.py")
        scale = self.command.split()[-1]
        self.assertEqual(self.option(args, "--baseline-cmd"),
                         f"python3 scripts/bench_baseline.py {scale}")
        self.assertEqual(self.option(args, "--prev-data"), "prev-data.js")
        self.assertEqual(self.option(args, "--suite"), "sparq engine")
        self.assertEqual(self.option(args, "--report-out"), "bench-hardzone-report.json")
        rebase = next(s for s in self.steps if s.get("name", "").startswith("Auto-ratchet"))
        self.assertLess(self.steps.index(self.gate), self.steps.index(rebase))

    def test_parse_confirmation_uses_the_same_driver_and_reads_its_own_output(self):
        # The first parse is inside the full suite. Both paths use measure_parse's
        # fixed corpus. --parse-only accepts an output path and no scale argument.
        step = next(s for s in self.steps if "Hard gate — perf regression" in s.get("name", ""))
        args = self.invocation(step, "scripts/perf-gate.py")
        self.assertEqual(args[2], self.published)
        driver = self.command.rsplit(" ", 1)[0]
        path = "/tmp/perf-remeasure.json"
        self.assertEqual(self.option(args, "--remeasure-cmd"),
                         f"{driver} --parse-only {path} >/dev/null 2>&1 && cat {path}")
        self.assertEqual(self.option(args, "--remeasure-k"), "4")

    def test_the_confirmation_step_keeps_the_same_main_push_guard(self):
        """MUTANT: widen/narrow the step `if:` => RED.

        The confirmation rides the existing step, so it must inherit exactly its guard: a
        widened guard would re-run the full suite on PRs (which are --deterministic-only and
        already strictly gated by perf-gate.py), and a narrowed one would silently disable the
        gate itself.
        """
        cond = str(self.gate.get("if", ""))
        self.assertEqual(cond, "github.event_name != 'schedule' && github.ref == 'refs/heads/main'")

    def test_gate_module_defaults_are_fail_closed_without_a_command(self):
        """MUTANT: make remeasure_fn default to something truthy => RED.

        The behaviour every OTHER lane depends on: with no --remeasure-cmd the gate must be
        byte-identical to its pre-confirmation behaviour.
        """
        hz = _load_gate_module()
        code, rep = hz.evaluate([{"name": "q_us", "value": 2400.0, "unit": "us"}],
                                {"q_us": [1000.0] * 5})
        self.assertEqual(code, 1)
        hz.apply_remeasurement(rep, None, 1)
        self.assertEqual(len(rep["hard"]), 1, "no remeasure_fn must relieve nothing")
        self.assertEqual(hz.gate_exit_code(rep), 1)


class TestBaselineCommand(unittest.TestCase):
    """Use the real driver in two tiny trees. No remote or compiler is available."""

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.tmp = self.root / "scratch"
        self.tmp.mkdir()
        (self.root / "scripts").mkdir()
        for script in ("bench_baseline.py", "ci-bench.sh"):
            shutil.copyfile(REPO_ROOT / "scripts" / script, self.root / "scripts" / script)
        tools = self.root / "bin"
        tools.mkdir()
        self.env = {"PATH": f"{tools}:{os.defpath}", "GIT_ALLOW_PROTOCOL": "file",
                    "TMPDIR": str(self.tmp), "FIXTURE": str(self.root),
                    "CARGO_TARGET_DIR": str(self.root / "current-build")}

        def stub(path, script):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("#!/bin/bash\nset -euo pipefail\n" + script)
            path.chmod(0o755)

        for tool in ("javac", "rapper"):
            stub(tools / tool, "exit 1")
        stub(tools / "git", r"""
case "$*" in
  'remote get-url origin') echo fixture ;;
  'init -q '*) mkdir -p "$3" ;;
  'fetch -q --depth=1 --no-tags fixture '*)
    [[ "$PWD" == "$TMPDIR"/* ]]
    printf '%s\n' "$6" > fetched
    [[ "$FAULT" != fetch ]] ;;
  'checkout -q --detach '*)
    [[ "$PWD" == "$TMPDIR"/* && "$4" == "$(cat fetched)" ]]
    mkdir -p scripts
    echo 'exit 88' > scripts/ci-bench.sh
    cp -r "$FIXTURE/bench" .
    echo "$4" >> "$FIXTURE/log"
    [[ "$FAULT" != checkout ]] ;;
  *) exit 90 ;;
esac
""")
        stub(tools / "cargo", r"""
[[ "$*" == 'build --locked --release -q -p sparq-cli -p sparq-bench' ]]
if [[ -f fetched ]]; then
    [[ "$CARGO_TARGET_DIR" == "$PWD/target" ]]
    mkdir -p target/release
    cp "$FIXTURE/bin/base-cli" target/release/sparq-cli
    cp "$FIXTURE/bin/dump" target/release/sparq-bench
    if [[ "$FAULT" == build ]]; then exit 9; fi
fi
""")
        stub(tools / "dump", r"""
[[ "$1" == dump && "$2" == 200000 ]]
touch "$3"
""")
        stub(self.root / "bench/lubm/run.sh", r"""
[[ "$ITERS" == 3 ]]
"$CLI" lubm
""")
        (self.root / "bench/operators/queries").mkdir(parents=True)
        executable = r"""
case "$1" in
  lubm) printf 'q04\t1\t%s\nq05\t1\t209\n' "$value" ;;
  bench) [[ "$4" == bench/operators/queries && "$5" == 3 ]]
         printf 'q01_bgp\t1\t%s\n' "$value" ;;
  *) exit 97 ;;
esac
echo "$side $1" >> "$FIXTURE/log"
[[ "$FAULT" != "$side-$1" ]]
"""
        stub(tools / "base-cli", "side=baseline value=213\n" + executable)
        target = self.root / "current-build/release"
        stub(target / "sparq-cli", "side=current value=215\n" + executable)
        shutil.copy(tools / "dump", target / "sparq-bench")
        self.sha = "f4" * 20
        self.command = [sys.executable, "scripts/bench_baseline.py", "200000", self.sha]
        self.original = self.snapshot()

    def snapshot(self):
        return {p.relative_to(self.root): p.read_bytes() for p in self.root.rglob("*")
                if p.is_file() and p.name != "log"}

    def compare(self, *names, fault=""):
        result = subprocess.run([*self.command, *names], cwd=self.root,
                                env=dict(self.env, FAULT=fault), capture_output=True, text=True)
        self.assertEqual(list(self.tmp.iterdir()), [])
        self.assertEqual(self.snapshot(), self.original)
        return result

    def test_select_only_requested_suites_once_back_to_back(self):
        result = self.compare("op_q01_bgp_json_us", "lubm_q04_count_us", "lubm_q05_count_us")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "log").read_text().splitlines(),
                         [self.sha, "baseline lubm", "current lubm",
                          *(["baseline bench"] * 3), *(["current bench"] * 3)])
        pair = json.loads(result.stdout)
        for side, value in (("baseline", 213), ("current", 215)):
            self.assertEqual(pair[side], [
                {"name": "lubm_q04_count_us", "unit": "us", "value": value},
                {"name": "lubm_q05_count_us", "unit": "us", "value": 209},
                *[{"name": f"op_q01_bgp_{mode}_us", "unit": "us", "value": value}
                  for mode in ("count", "materialize", "json")]])

    def test_only_current_uses_the_publishers_build_directory(self):
        self.env["CARGO_BUILD_BUILD_DIR"] = str(self.root / "warm build")
        (self.root / "scripts/ci-bench.sh").write_text(
            'printf "%s\\n" "${CARGO_BUILD_BUILD_DIR:-isolated}" >> "$FIXTURE/log"\n'
            'echo "[]" > "$4"\n')
        self.original = self.snapshot()
        result = self.compare("load_s")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.root / "log").read_text().splitlines(),
                         [self.sha, "isolated", str(self.root / "warm build")])

    def test_failed_stage_cannot_supply_measurements(self):
        for fault, reason in [
            ("fetch", "git fetch failed"), ("checkout", "git checkout failed"),
            ("build", "baseline-lubm build failed"),
            ("baseline-lubm", "baseline-lubm benchmark failed"),
            ("current-lubm", "current-lubm benchmark failed"),
            ("baseline-bench", "baseline-op benchmark failed"),
        ]:
            with self.subTest(fault=fault):
                name = "op_q01_bgp_count_us" if fault == "baseline-bench" else "lubm_q04_count_us"
                result = self.compare(name, fault=fault)
                self.assertEqual(result.returncode, 1)
                self.assertIn(reason, result.stdout)

    def test_unknown_suite_fails_instead_of_running_everything(self):
        result = self.compare("unknown_query_us")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("unknown suite", result.stderr)

    def test_nonstandard_suite_prefixes(self):
        (self.root / "scripts/ci-bench.sh").write_text(
            'echo "$2" >> "$FIXTURE/log"\necho "[]" > "$4"\n')
        self.original = self.snapshot()
        result = self.compare("q01_star_count_us", "snikmeta_decode_s", "zk_trace_capture_us",
                              "zk_commit_iri_us", "rsp_persistentdict_triples_per_s")
        self.assertEqual(result.returncode, 0, result.stderr)
        expected = ["hdt", "rsp", "synthetic", "zk", "zk-trace"]
        self.assertEqual((self.root / "log").read_text().splitlines(),
                         [self.sha] + [name for name in expected for _ in range(2)])

    def test_bad_arguments_never_reach_git(self):
        bad = self.compare("../path_us")
        self.assertEqual(bad.returncode, 1)
        self.assertIn("invalid timing metric prefix", bad.stdout)
        self.command[-1] = "HEAD"
        bad = self.compare("lubm_q04_count_us")
        self.assertEqual(bad.returncode, 1)
        self.assertIn("published commit id", bad.stdout)
        self.assertFalse((self.root / "log").exists())

    def test_invalid_driver_output_fails_the_command(self):
        for body in ('echo "{}" > "$4"', 'echo "{" > "$4"', 'exit 0'):
            with self.subTest(body=body):
                (self.root / "scripts/ci-bench.sh").write_text(body + "\n")
                self.original = self.snapshot()
                result = self.compare("lubm_q04_count_us")
                self.assertEqual(result.returncode, 1)
                self.assertIn("could not prepare or read comparison", result.stdout)

    def test_driver_failure_overrules_complete_output(self):
        (self.root / "scripts/ci-bench.sh").write_text(
            """echo '[{"name":"lubm_q04_count_us","unit":"us","value":209}]' > "$4"
exit 12
""")
        self.original = self.snapshot()
        result = self.compare("lubm_q04_count_us")
        self.assertEqual(result.returncode, 1)
        self.assertIn("baseline-lubm benchmark failed (exit 12)", result.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
