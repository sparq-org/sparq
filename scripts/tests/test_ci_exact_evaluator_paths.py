"""Mandatory evaluator selection must never hide an uncertain diff."""

import importlib.util
import contextlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import textwrap
import tomllib
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location(
    "ci_exact_evaluator_paths", Path(__file__).parents[1] / "ci_exact_evaluator_paths.py"
)
selector = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(selector)
BASE, HEAD = "a" * 40, "b" * 40
sys.path.insert(0, str(Path(__file__).resolve().parent))
from _workflow_trigger_paths import classifier_globs, suite_paths, trigger_paths  # noqa: E402
EXACT_INPUTS = ["zk/sparql-evaluator/fixtures/case.json", "crates/sparq-engine/src/exec.rs",
                "crates/sparq-core/Cargo.toml", "crates/sparq-substrate/src/lib.rs",
                "crates/sparq-vc/src/ecdsa.rs",
                "crates/sparq-canon/src/lib.rs", "crates/sparq-canon/Cargo.toml",
                "vendor/spargebra/src/parser.rs", "vendor/spargebra-shim/Cargo.toml",
                "crates/sparq-query-protocol/src/lib.rs", ".cargo/config.toml", "Cargo.lock",
                "Cargo.toml", "rust-toolchain.toml", ".github/workflows/zk-exact-evaluator.yml",
                "scripts/ci_exact_evaluator_paths.py", "scripts/ci_exact_evaluator_evidence.py",
                "scripts/tests/test_ci_exact_evaluator_evidence.py", "vendor/zk-sdk/risc0-build/src/lib.rs",
                "bench/zk-bindings/exact_ci.py", "bench/zk-bindings/corpus.py",
                "bench/zk-bindings/exact-originals.json", "crates/sparq-conformance/examples/proof_corpus.rs",
                "bench/differential-divergences.json", "crates/sparq-bench/src/fuzz.rs",
                ".github/workflows/zk-toolchain.yml", ".github/actions/zk-exact-setup/action.yml"]


ROOT = Path(__file__).resolve().parents[2]
EVALUATOR = ROOT / "zk/sparql-evaluator"
CI_FAST = ROOT / ".github/workflows/ci-fast.yml"
#: The per-job layout the required check used to share a file with.
CI_MAIN = ROOT / ".github/workflows/ci-main.yml"
ENGINE_WORKFLOW = ROOT / ".github/workflows/zk-exact-engine.yml"
EXACT_WORKFLOW = ROOT / ".github/workflows/zk-exact-evaluator.yml"


DEP_KINDS = ("dependencies", "dev-dependencies", "build-dependencies")


def _manifest(crate: Path) -> dict:
    return tomllib.loads((crate / "Cargo.toml").read_text())


def _owning_workspace(crate: Path, data: dict):
    """The workspace root Cargo would use for `crate`, or None outside any workspace."""
    if "workspace" in data:
        return crate
    explicit = data.get("package", {}).get("workspace")
    if explicit is not None:
        return (crate / explicit).resolve()
    for parent in crate.parents:
        manifest = parent / "Cargo.toml"
        if manifest.is_file() and "workspace" in tomllib.loads(manifest.read_text()):
            return parent
    return None


def _members(crate: Path, data: dict):
    for pattern in data.get("workspace", {}).get("members", []):
        matches = sorted(p for p in crate.glob(pattern) if (p / "Cargo.toml").is_file())
        if not matches:
            raise AssertionError(f"workspace member {pattern!r} in {crate} matches no crate")
        yield from matches


def _path_deps(crate: Path, data: dict):
    """Yield every local crate one manifest can build, resolving `workspace = true`."""
    tables = [(data.get(k, {}), crate) for k in DEP_KINDS]
    tables += [(t.get(k, {}), crate) for t in data.get("target", {}).values() for k in DEP_KINDS]
    workspace_deps = {}
    ws = _owning_workspace(crate, data)
    if ws is not None:
        ws_data = data if ws == crate else _manifest(ws)
        workspace_deps = ws_data.get("workspace", {}).get("dependencies", {})
        # Workspace dependencies, patches and replacements resolve from the workspace root.
        tables += [(t, ws) for t in ws_data.get("patch", {}).values()]
        tables += [(ws_data.get("replace", {}), ws), (workspace_deps, ws)]
    for table, base in tables:
        for name, spec in table.items():
            if isinstance(spec, dict) and spec.get("workspace") is True:
                spec, base_dir = workspace_deps.get(name, {}), ws
            else:
                base_dir = base
            if isinstance(spec, dict) and "path" in spec:
                yield (base_dir / spec["path"]).resolve()


def path_closure(seeds):
    """Every local crate reachable from `seeds` through members, guests and path deps."""
    seen, todo = set(), [Path(d).resolve() for d in seeds]
    while todo:
        crate = todo.pop()
        if crate in seen:
            continue
        seen.add(crate)
        data = _manifest(crate)
        todo += list(_members(crate, data))
        todo += [crate / m for m in data.get("package", {}).get("metadata", {})
                 .get("risc0", {}).get("methods", [])]
        todo += list(_path_deps(crate, data))
    return seen


def evaluator_path_closure():
    """Every local crate the evaluator workspace and guest workspaces can build."""
    guests = ("guest", "guest-authrdf", "guest-canon", "guest-mpc-input")
    return path_closure([EVALUATOR, *(EVALUATOR / "methods" / guest for guest in guests)])


def completed(stdout=b""):
    return subprocess.CompletedProcess([], 0, stdout)


def workflow_jobs(path):
    return dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)",
                           path.read_text().split("jobs:\n", 1)[1], re.M | re.S))


class EvaluatorDocumentationGate(unittest.TestCase):
    def test_classifier_selects_documentation_inputs_including_its_own_workflow(self):
        workflow = ".github/workflows/ci-fast.yml"
        self.assertFalse(selector.relevant_path(workflow))
        for event in ("pull_request", "merge_group"):
            for path, expected in ((workflow, True), ("docs/design.md", False),
                                   ("zk/sparql-evaluator/host/src/authenticated_rdf.rs", True),
                                   ("zk/sparql-evaluator/scripts/check_adapter_doc_links.py", True),
                                   ("crates/sparq-query-protocol/src/lib.rs", True),
                                   (".github/actions/zk-exact-setup/action.yml", True)):
                with self.subTest(event=event, path=path), patch.object(
                    selector.subprocess, "run", side_effect=[completed(), completed(path.encode() + b"\0")],
                ):
                    self.assertEqual(selector.requires_execution(event, BASE, HEAD, "evaluator-docs"), expected)
        self.assertTrue(selector.requires_execution("pull_request", "", HEAD, "evaluator-docs"))
        self.assertTrue(selector.requires_execution("workflow_dispatch", "", "", "evaluator-docs"))

    def test_a_pull_request_does_not_classify_or_build_the_evaluator_docs(self):
        """These legs are keyed on this classifier rather than on the required check's
        tier, so in that one job they would set up a second toolchain and build rustdoc
        for a diff the tier had called inert. They run after the merge; what a pull
        request keeps is the wiring test, as one of the gate's guards."""
        gate = workflow_jobs(CI_FAST)["ci-fast"]
        for absent in ("ci_exact_evaluator_paths.py", "zk-exact-setup", "cargo doc",
                       "EXACT_HEAD_SHA", "steps.docs.outputs"):
            with self.subTest(absent):
                self.assertNotIn(absent, gate)
        self.assertIn("scripts.tests.test_ci_exact_evaluator_paths", gate)
        # ...and the one copy that does classify compares against the push's own base.
        docs = workflow_jobs(CI_MAIN)["evaluator-docs"]
        self.assertIn("          EXACT_BASE_SHA: ${{ github.event.before }}\n", docs)

    def test_required_job_runs_both_strict_builds_and_html_check_when_selected(self):
        docs = workflow_jobs(CI_MAIN)["evaluator-docs"]
        _header, body = docs.split("    steps:\n", 1)
        # The whole of ci-main.yml runs after the merge, so the job carries no condition;
        # on a pull request the single `ci-fast` job runs these same steps.
        self.assertEqual(re.findall(r"^    if:.*$", docs, re.M), [])
        self.assertNotIn("continue-on-error:", docs)
        steps = body.split("\n      - ")
        self.assertIn("fetch-depth: 2", steps[0])
        self.assertIn("        run: python3 -m unittest discover -s scripts/tests -p "
                      "'test_ci_exact_evaluator_paths.py'\n", docs)
        classify, guard, setup, rustdoc = (
            next(step for step in steps if step.startswith(f"name: {name}\n"))
            for name in ("Classify evaluator documentation inputs", "Require explicit documentation classification",
                         "Set up exact evaluator toolchains", "Check detached evaluator documentation")
        )
        self.assertEqual(docs.count("        if:"), 2)
        self.assertIn("        id: changes\n", classify)
        self.assertIn("        run: python3 scripts/ci_exact_evaluator_paths.py --scope evaluator-docs\n", classify)
        self.assertIn("          EXACT_HEAD_SHA: ${{ github.sha }}\n", classify)
        # merge_group reaches ci-fast.yml only, so main's copy reads the push's own base.
        self.assertIn("          EXACT_BASE_SHA: ${{ github.event.before }}\n", classify)
        self.assertIn("          DOCS_REQUIRED: ${{ steps.changes.outputs.required }}\n", guard)
        ordered = [classify, guard, setup, rustdoc]
        self.assertEqual([step for step in steps if step in ordered], ordered)
        for step in (setup, rustdoc):
            self.assertEqual(re.findall(r"^        if: .+$", step, re.M),
                             ["        if: steps.changes.outputs.required == 'true'"])
        self.assertIn("        uses: ./.github/actions/zk-exact-setup\n", setup)
        self.assertIn("          RUSTDOCFLAGS: '-D warnings'\n", rustdoc)
        cargo = "cargo doc --locked --manifest-path zk/sparql-evaluator/Cargo.toml --workspace --no-deps"
        self.assertEqual(textwrap.dedent(rustdoc.split("        run: |\n", 1)[1]).strip().splitlines(), [
            f"{cargo} --features phase-cycles",
            f"{cargo} --all-features",
            'python3 zk/sparql-evaluator/scripts/check_adapter_doc_links.py "$CARGO_TARGET_DIR/doc"',
        ])
        self.assertNotIn("check_adapter_doc_links.py", EXACT_WORKFLOW.read_text())

    def test_missing_or_invalid_classification_fails_the_docs_job(self):
        docs = workflow_jobs(CI_MAIN)["evaluator-docs"]
        step = next(s for s in docs.split("\n      - ")
                    if s.startswith("name: Require explicit documentation classification\n"))
        script = textwrap.dedent(step.split("        run: |\n", 1)[1])
        for output, accepted in (("true", True), ("false", True), ("", False), ("TRUE", False)):
            with self.subTest(output=output):
                result = subprocess.run(["bash", "-e", "-c", script], capture_output=True,
                                        env=dict(os.environ, DOCS_REQUIRED=output))
                self.assertEqual(result.returncode, 0 if accepted else 1)

    def test_native_zkrdf_and_published_exchange_run_together(self):
        jobs = workflow_jobs(CI_MAIN)
        job = jobs["test-zkrdf"]
        self.assertNotIn("    needs:", job)
        self.assertNotIn("continue-on-error:", job)
        # It runs after the merge with no condition of its own; on a pull request the one
        # `ci-fast` job runs the same two commands, gated on the plan's zkRDF output,
        # which test_ci_fast_scope.py checks.
        self.assertEqual(set(re.findall(r"(?m)^ +if: .*$", job)), set())
        for body in (job, workflow_jobs(CI_FAST)["ci-fast"]):
            self.assertIn("run: cargo test --locked -p sparq-zkrdf\n", body)
            self.assertIn("test_name=published_ask_exchange_checks_acceptance_and_refusal_codes", body)
            self.assertIn('--ignored --exact "$test_name"', body)
            self.assertIn("grep -E '^test result: ok\\. 1 passed; 0 failed; 0 ignored;'", body)
        self.assertNotIn("cargo test --locked -p sparq-zkrdf\n", jobs["test"])

    def test_the_required_check_runs_these_legs_itself(self):
        """There is no aggregator left to wait on. The required check reports only what
        its own job ran, so the documentation and zkRDF legs must be steps of that job —
        a verdict assembled from `needs:` could be satisfied by a skipped dependency."""
        gate = workflow_jobs(CI_FAST)["ci-fast"]
        self.assertIn("    name: ci-fast\n", gate)
        self.assertEqual(re.findall(r"^    (?:if|needs):.*$", gate, re.M), [])
        self.assertNotIn("toJSON(needs)", gate)
        self.assertNotIn("needs.", gate)
        for command in ("cargo test --locked -p sparq-zkrdf",
                        "scripts.tests.test_ci_exact_evaluator_paths"):
            with self.subTest(command):
                self.assertIn(command, gate)


class ExactEngine(unittest.TestCase):
    def test_the_run_on_main_covers_engine_and_adapter_inputs(self):
        paths = suite_paths("zk-exact-engine.yml")
        self.assertFalse(any(path.startswith("!") for path in paths))
        for crate in ("sparq-zk-exact", "sparq-zk-exact-wasm", "sparq-whir", "sparq-core", "sparq-engine", "sparq-substrate",
                      "sparq-merkle-suite", "sparq-zk", "sparq-canon"):
            self.assertIn(f"crates/{crate}/**", paths)
        for path in ("vendor/spargebra/**", "vendor/spargebra-shim/**", "proof-methods/answers/**",
                     "Cargo.toml", "Cargo.lock", "rust-toolchain.toml",
                     ENGINE_WORKFLOW.relative_to(ROOT).as_posix()):
            self.assertIn(path, paths)
        for script in re.findall(r"(?:python3|bash) (scripts/\S+)", ENGINE_WORKFLOW.read_text()):
            self.assertIn(script, paths)
        for lint in (trigger_paths(ROOT / ".github/workflows/actionlint.yml", "pull_request"),
                     suite_paths("actionlint.yml")):
            self.assertIn(".github/workflows/**", lint)

    def test_whole_suite_on_each_backend(self):
        jobs = workflow_jobs(ENGINE_WORKFLOW)
        self.assertEqual(set(jobs), {"portable", "arkworks", "bindings", "compact"})
        for backend, flags in (("portable", ""), ("arkworks", " --release --no-default-features")):
            job = jobs[backend]
            self.assertNotRegex(job, r"(?m)^ +(?:if|continue-on-error|matrix):")
            self.assertIn(f"SPARQ_EXPECT_EXACT_PROVER={backend} cargo test --locked "
                          f"-p sparq-zk-exact{flags} -- ", job)
            self.assertIn("| python3 scripts/check-exact-tests.py native", job)
        self.assertIn("bash scripts/tests/test_exact_json.sh", jobs["portable"])
        self.assertNotIn("test_exact_routing.sh", jobs["portable"])
        self.assertIn("EXPECTED: arkworks", jobs["arkworks"])
        self.assertIn("bash scripts/tests/test_exact_routing.sh --no-default-features", jobs["arkworks"])
        for suite in ("test_exact_blinding", "test_bench_routing"):
            self.assertIn(f"python3 scripts/tests/{suite}.py", jobs["arkworks"])

    def test_the_bindings_run_natively_in_node_and_in_a_browser(self):
        job = workflow_jobs(ENGINE_WORKFLOW)["bindings"]
        self.assertNotRegex(job, r"(?m)^ +(?:if|continue-on-error):")
        for command in ("cargo test --locked --release -p sparq-whir -p sparq-zk-exact-wasm",
                        "wasm-pack test --node --release",
                        "wasm-pack test --node --release -- --locked -- --include-ignored",
                        'node tests/js/node.mjs "$RUNNER_TEMP"',
                        'node tests/js/browser.mjs "$RUNNER_TEMP"'):
            self.assertRegex(job, rf"(?m)^ +(?:run: )?{re.escape(command)}$")

    def test_compact_step_requires_both_suites_and_a_successful_cargo_run(self):
        job = workflow_jobs(ENGINE_WORKFLOW)["compact"]
        self.assertNotRegex(job, r"(?m)^ +(?:if|continue-on-error):")
        step = next(s for s in job.split("\n      - ")
                    if s.startswith("name: Check the canonical predicate scan with the compact index\n"))
        script = textwrap.dedent(step.split("        run: |\n", 1)[1])
        canonical = [
            "max_spelling_controls_having_across_subjects",
            "subject_cut_uses_object_then_iri_across_slots",
            "tied_sequences_do_not_depend_on_the_slot_bound_or_page",
            "masked_values_keep_their_encounter_order_through_release",
            "construct_scans_charge_only_the_template_dependencies",
            "quantity_aliases_follow_the_original_object_until_a_scope_boundary",
            "distinct_inherits_the_first_complete_rank_even_if_the_key_is_hidden",
            "raw_prefix_iris_and_long_iri_copies_keep_the_compact_order",
            "a_primary_subject_key_does_not_replace_the_object_tie_break",
            "an_iri_subject_guarantee_permits_a_complete_public_sort",
            "fixed_subject_and_exported_copies_keep_quantity_order",
            "visible_object_rank_uses_its_projected_position",
            "no_identity_order_across_unknown_sources",
            "subject_aliases_cover_pages_in_either_direction",
            "private_pages_check_the_effective_order_operand",
            "order_ignores_unrelated_lookups",
            "fractional_and_iri_branches_can_order_pages",
            "projected_page_keys_use_legal_scan_terms",
            "private_cuts_respect_conjunctive_filter_constants",
            "fixed_subject_and_trimmed_orders_reject_swapped_rows",
            "restricted_pages_keep_the_varying_branch",
            "unbound_columns_are_identical_on_ties",
            "sample_subquery_starts_with_its_own_scope",
            "bound_copies_share_public_sort_and_count_demand",
            "lookup_keys_order_the_issued_rows",
            "bound_fallbacks_keep_the_direct_matrix",
            "distinct_subject_cuts",
            "count_discards_ranks_but_keeps_distinct_membership",
            "object_copies_use_one_public_tie_or_one_signed_key",
            "error_and_zero_are_distinct_sort_keys",
            "pages::ordered_page_admission_follows_the_key_operands",
            "pages::ordered_page_lookup_pairs_use_one_document",
            "pages::every_operator_can_supply_a_page_key",
            "request_policy_does_not_change_ordered_admission",
            "ordered_filters_keep_boolean_requirements_in_scope",
            "ordered_values_keep_rows_with_a_required_lookup",
            "ordered_pages_follow_only_live_bindings",
            "independent_type_lookups_keep_ordered_pages",
            "ordered_pages_enforce_signed_times_and_issuer_selection",
        ]
        expected = [f"test tests::bags::windows::canonical::{name} ... ok" for name in canonical]
        expected.append("test tests::bags::windows::extrema::"
                        "construct_cut_distinguishes_subjects_with_the_same_object ... ok")
        expected.extend([
            "test tests::bags::windows::aggregates::sum_and_avg_follow_the_engines_missing_variable_rule ... ok",
            "test plan::bounds::a_missing_domain_cannot_establish_tie_order ... ok",
        ])
        self.check_results(script, expected, "SPARQ_EXPECT_COMPACT", "sparq-core/compact-index")

    def test_ordered_json_requires_each_result_and_a_successful_cargo_run(self):
        job = workflow_jobs(ENGINE_WORKFLOW)["compact"]
        step = next(s for s in job.split("\n      - ") if s.startswith("name: Check insertion-ordered JSON\n"))
        script = textwrap.dedent(step.split("        run: |\n", 1)[1])
        names = [
            "plan::release::canonical_json_blank_node_ties_use_sorted_object_keys",
            "service::canonical_json_request_matches_the_default_profile",
            "service::profile_screen_precedes_setup_and_requires_one_unambiguous_method",
            "service::canonical_json_select_preserves_row_order_and_multiplicity",
            "tests::bags::canonical_json_numeric_variable_names_and_utf8",
            "tests::bags::canonical_json_construct_round_trip",
        ]
        self.check_results(script, [f"test {name} ... ok" for name in names],
                           "SPARQ_EXPECT_ORDERED_JSON", "serde_json/preserve_order")

    def check_results(self, script, expected, flag, feature):
        with tempfile.TemporaryDirectory() as tmp:
            cargo = Path(tmp) / "cargo"
            cargo.write_text(f"""#!/bin/bash
set -eu
test "${flag}" = 1
[[ " $* " == *" --features {feature} "* ]]
printf '%s\\n' "$RESULT"
exit "$STATUS"
""")
            cargo.chmod(0o755)
            cases = [(expected, 0, True), ([], 0, False), (expected, 1, False)]
            cases.append((expected + expected[:1], 0, False))
            cases.extend((expected[:i] + expected[i + 1:], 0, False) for i in range(len(expected)))
            for names, code, ok in cases:
                with self.subTest(names=names, code=code):
                    summary = f"test result: ok. {len(names)} passed; 0 failed;"
                    env = dict(os.environ, PATH=f"{tmp}{os.pathsep}{os.environ['PATH']}",
                               RUNNER_TEMP=tmp, RESULT="\n".join([*names, summary]), STATUS=str(code))
                    result = subprocess.run(["bash", "-c", script], cwd=ROOT, env=env, capture_output=True)
                    self.assertEqual(result.returncode == 0, ok, result.stderr)


class ExactEvaluatorSelection(unittest.TestCase):
    def test_proof_and_reproducibility_jobs_are_separate_and_classification_gated(self):
        workflow = EXACT_WORKFLOW.read_text()
        jobs = workflow_jobs(EXACT_WORKFLOW)
        self.assertIn("exact-evaluator", jobs)
        self.assertIn("guest-reproducibility", jobs)
        self.assertIn("\npermissions:\n  contents: read\n", workflow)
        for name, output in (("exact-evaluator", "proof_required"), ("guest-reproducibility", "required")):
            with self.subTest(job=name):
                job = jobs[name]
                header = job.split("    steps:\n", 1)[0]
                self.assertNotIn("needs:", header)
                self.assertNotIn("permissions:", header)
                self.assertNotIn("continue-on-error:", job)
                self.assertEqual([line.strip() for line in header.splitlines()
                                  if line.strip().startswith("if:")], [
                    "if: github.event_name != 'pull_request'",
                ])
                steps = job.split("\n      - ")[1:]
                by_name = {step.splitlines()[0].removeprefix("name: "): step for step in steps}
                self.assertIn("Classify exact-evaluator inputs (fail closed)", by_name)
                self.assertIn("Require explicit classification output", by_name)
                classify = by_name["Classify exact-evaluator inputs (fail closed)"]
                self.assertIn("\n        id: changes\n", classify)
                self.assertIn("\n        run: python3 scripts/ci_exact_evaluator_paths.py\n", classify)
                self.assertIn("EXACT_BASE_SHA: ${{ steps.merge_parent.outputs.sha || github.event.pull_request.base.sha || github.event.merge_group.base_sha || github.event.before }}", classify)
                self.assertIn("EXACT_HEAD_SHA: ${{ steps.merge_parent.outputs.sha && github.sha || github.event.pull_request.head.sha || github.event.merge_group.head_sha || github.sha }}", classify)
                require = by_name["Require explicit classification output"]
                self.assertEqual([line.strip() for line in require.splitlines()[1:]
                                  if line.strip()], [
                    "env:", "EXECUTION_REQUIRED: ${{ steps.changes.outputs.required }}",
                    "PROOF_REQUIRED: ${{ steps.changes.outputs.proof_required }}",
                    "run: |", 'case "$EXECUTION_REQUIRED:$PROOF_REQUIRED" in',
                    "true:true|true:false|false:false) ;;",
                    '*) echo "Missing or invalid exact-evaluator classification" >&2; exit 1 ;;',
                    "esac",
                ])
                self.assertLess(steps.index(classify), steps.index(require))
                for step in steps:
                    title = step.splitlines()[0]
                    if title.startswith("uses: actions/checkout@") or title in (
                        "name: Classify exact-evaluator inputs (fail closed)",
                        "name: Require explicit classification output",
                    ):
                        expected = []
                    elif title == "name: Resolve pull request merge parent":
                        expected = ["if: github.event_name == 'pull_request'"]
                    elif title == "name: Successful irrelevant-diff classification":
                        expected = [f"if: steps.changes.outputs.{output} == 'false'"]
                    elif "uses: actions/upload-artifact@" in step:
                        expected = [f"if: always() && steps.changes.outputs.{output} == 'true'"]
                    else:
                        expected = [f"if: steps.changes.outputs.{output} == 'true'"]
                        self.assertLess(steps.index(require), steps.index(step))
                    self.assertEqual([line.strip() for line in step.splitlines()
                                      if line.startswith("        if:")], expected, title)
                self.assertIn("persist-credentials: false", steps[0])
                self.assertIn("fetch-depth: 2", steps[0])
                for action in re.findall(r"^\s+(?:- )?uses: (\S+)", job, re.M):
                    if action.startswith("./"):
                        self.assertEqual(action, "./.github/actions/zk-exact-setup")
                    else:
                        self.assertRegex(action, r"^[\w-]+/[\w-]+@[0-9a-f]{40}$")
        proof, repeat = jobs["exact-evaluator"], jobs["guest-reproducibility"]
        self.assertIn("\n    timeout-minutes: 180\n", proof)
        self.assertIn("\n    timeout-minutes: 90\n", repeat)
        self.assertIn("cache-key: zk-exact-evaluator-risc0-3.0.6-rust-1.97.0", proof)
        self.assertIn("cache-key: zk-guest-reproducibility-risc0-3.0.6-rust-1.97.0", repeat)
        self.assertNotIn("sparq-guest-determinism", proof)
        self.assertNotIn("ci_exact_evaluator_evidence.py", repeat)
        self.assertIn("ci_exact_evaluator_evidence.py", proof)
        self.assertEqual(repeat.count("python3 zk/sparql-evaluator/scripts/guest_determinism.py --output"), 1)
        self.assertIn("name: guest-reproducibility-${{ github.sha }}-${{ github.run_attempt }}", repeat)
        self.assertIn("path: ${{ runner.temp }}/sparq-guest-determinism", repeat)
        self.assertIn("if-no-files-found: error", repeat)

    def test_both_jobs_require_shared_toolchain_action(self):
        jobs = workflow_jobs(EXACT_WORKFLOW)
        for name, output, key in (
            ("exact-evaluator", "proof_required", "zk-exact-evaluator-risc0-3.0.6-rust-1.97.0"),
            ("guest-reproducibility", "required", "zk-guest-reproducibility-risc0-3.0.6-rust-1.97.0"),
        ):
            with self.subTest(job=name):
                steps = jobs[name].split("\n      - ")[1:]
                matches = [step for step in steps if
                           "\n        uses: ./.github/actions/zk-exact-setup\n" in step]
                self.assertEqual(len(matches), 1)
                expected = [
                    "name: Set up exact evaluator toolchains",
                    f"if: steps.changes.outputs.{output} == 'true'",
                    "uses: ./.github/actions/zk-exact-setup",
                    "with:", f"cache-key: {key}",
                ]
                if name == "exact-evaluator":
                    expected.append("clippy: 'true'")
                self.assertEqual([line.strip() for line in matches[0].splitlines()
                                  if line.strip()], expected)
                index = steps.index(matches[0])
                self.assertTrue(steps[0].startswith("uses: actions/checkout@"))
                self.assertTrue(any(step.startswith("name: Require explicit classification output\n")
                                    for step in steps[1:index]))
                self.assertNotIn("Swatinem/rust-cache@", jobs[name])
                self.assertNotIn("rustup ", jobs[name])
                self.assertNotIn("curl ", jobs[name])

    def test_shared_toolchain_action_retains_pins_shells_and_exports(self):
        action = (ROOT / ".github/actions/zk-exact-setup/action.yml").read_text()
        self.assertIn("\nruns:\n  using: composite\n  steps:\n", action)
        steps = action.split("\n    - ")[1:]
        self.assertEqual(len(steps), 3)
        for step, name in zip(steps[:2], ("Install checksum-pinned RISC Zero binaries and guest Rust",
                                     "Activate pinned host Rust")):
            header = step.split("      run: |\n", 1)[0]
            expected = [f"name: {name}", "shell: bash"]
            if name == "Activate pinned host Rust":
                expected += ["env:", "INSTALL_CLIPPY: ${{ inputs.clippy }}"]
            self.assertEqual([line.strip() for line in header.splitlines()
                              if line.strip() and not line.strip().startswith("#")], expected)
        install = steps[0]
        for digest, archive in (("615d961bfb81d318db5071d7548389c850e324ac7f421c075176daf26082a60a", "cli.tgz"),
                                ("100b597d605b706bec94e1d32bfaaf5851df8d75173f986d4b56a3e90916be53", "rust.tar.gz")):
            self.assertIn(f'echo "{digest}  $tool_root/{archive}" | sha256sum --check --strict', install)
        self.assertIn("https://github.com/risc0/risc0/releases/download/v3.0.6/", install)
        self.assertIn("https://github.com/risc0/rust/releases/download/r0.1.97.0/", install)
        for export in ('echo "$tool_root/bin" >> "$GITHUB_PATH"',
                       'echo "RISC0_HOME=$tool_root/home" >> "$GITHUB_ENV"',
                       'echo "RISC0_SERVER_PATH=$tool_root/bin/r0vm" >> "$GITHUB_ENV"'):
            self.assertIn(export, install)
        self.assertEqual([line.strip() for line in steps[1].split("      run: |\n", 1)[1].splitlines()
                          if line.strip()], ["rustup show active-toolchain", 'if [ "$INSTALL_CLIPPY" = true ]; then',
                                             "rustup component add clippy", "fi"])
        self.assertEqual([line.strip() for line in steps[2].splitlines() if line.strip()], [
            "uses: Swatinem/rust-cache@df37377b3192c40600c03a34012e0a8131f55926 # v2",
            "with:", "key: ${{ inputs.cache-key }}-2", "workspaces: zk/sparql-evaluator",
            "save-if: ${{ github.ref == 'refs/heads/main' }}",
        ])
        clippy_input = action.split("  clippy:\n", 1)[1].split("runs:\n", 1)[0]
        self.assertIn("    default: 'false'\n", clippy_input)
        for paths in (trigger_paths(ROOT / ".github/workflows/zk-exact-evaluator.yml",
                                    "pull_request"), suite_paths("zk-exact-evaluator.yml")):
            self.assertIn(".github/actions/zk-exact-setup/**", paths)
        self.assertTrue(selector.relevant_path(".github/actions/zk-exact-setup/action.yml"))
        for paths in (trigger_paths(ROOT / ".github/workflows/actionlint.yml", "pull_request"),
                      suite_paths("actionlint.yml")):
            self.assertIn(".github/actions/**", paths)

    def test_workflow_always_creates_the_gate_and_checks_classification(self):
        workflow = (Path(__file__).parents[2] / ".github/workflows/zk-exact-evaluator.yml").read_text()
        self.assertIn("  merge_group:\n    types: [checks_requested]", workflow)
        self.assertIn("name: real exact-dataset guest and proof", workflow)
        self.assertIn("Require explicit classification output", workflow)
        self.assertIn("python3 scripts/ci_exact_evaluator_paths.py", workflow)
        self.assertIn("python3 scripts/ci_exact_evaluator_evidence.py", workflow)

    def test_classifier_outputs_split_pull_requests_and_preserve_other_events(self):
        cases = [
            ("pull_request", "crates/sparq-engine/src/exec.rs", (True, False)),
            ("pull_request", "crates/sparq-core/Cargo.toml", (True, False)),
            ("pull_request", "crates/sparq-substrate/src/join.rs", (True, False)),
            ("pull_request", "crates/sparq-engine/tests/fixtures/builtin_edges.json", (True, False)),
            ("pull_request", "zk/sparql-evaluator/model/src/lib.rs", (True, True)),
            ("pull_request", ".github/actions/zk-exact-setup/action.yml", (True, True)),
            ("pull_request", "crates/sparq-engine/src/exec.rs\0docs/design.md", (True, False)),
            ("pull_request", "crates/sparq-engine/src/exec.rs\0zk/sparql-evaluator/Cargo.toml", (True, True)),
            ("pull_request", "docs/design.md", (False, False)),
        ]
        for event in ("push", "merge_group", "workflow_dispatch"):
            cases.append((event, "crates/sparq-engine/src/exec.rs", (True, True)))
        # A merge_group diff can still be proven inert. A run on main cannot: see
        # execution_requirements, which runs it in full so a replaced batch loses nothing.
        cases.append(("merge_group", "docs/design.md", (False, False)))
        cases.append(("push", "docs/design.md", (True, True)))
        for event, paths, (required, proof) in cases:
            with self.subTest(event=event, paths=paths), tempfile.TemporaryDirectory() as tmp:
                output = Path(tmp) / "output"
                env = {"GITHUB_EVENT_NAME": event, "EXACT_BASE_SHA": BASE,
                       "EXACT_HEAD_SHA": HEAD, "GITHUB_OUTPUT": str(output)}
                with patch.dict(selector.os.environ, env), \
                        patch.object(sys, "argv", ["ci_exact_evaluator_paths.py"]), \
                        patch.object(selector.subprocess, "run", side_effect=[
                            completed(), completed(paths.encode() + b"\0")]) as run, \
                        contextlib.redirect_stdout(io.StringIO()):
                    selector.main()
                self.assertEqual(output.read_text(),
                                 f"required={str(required).lower()}\nproof_required={str(proof).lower()}\n")
                self.assertEqual(
                    run.call_count, 0 if event in ("workflow_dispatch", "push") else 2)

    def test_uncertain_pull_request_requires_both_jobs(self):
        for outcome in (OSError(), subprocess.CalledProcessError(1, "git"),
                        subprocess.TimeoutExpired("git", 60), completed(b"crates/sparq-engine/src/exec.rs")):
            with self.subTest(outcome=outcome), patch.object(selector.subprocess, "run", side_effect=[
                completed(), outcome,
            ]):
                self.assertEqual(selector.execution_requirements("pull_request", BASE, HEAD), (True, True))
        with patch.object(selector.subprocess, "run") as run:
            self.assertEqual(selector.execution_requirements("pull_request", "", HEAD), (True, True))
            run.assert_not_called()

    def test_missing_or_invalid_classifier_outputs_fail_both_job_guards(self):
        jobs = workflow_jobs(EXACT_WORKFLOW)
        for name in ("exact-evaluator", "guest-reproducibility"):
            steps = jobs[name].split("\n      - ")[1:]
            step = next(s for s in steps if s.startswith("name: Require explicit classification output\n"))
            script = textwrap.dedent(step.split("        run: |\n", 1)[1])
            for required, proof, accepted in (("true", "true", True), ("true", "false", True),
                                               ("false", "false", True), ("false", "true", False),
                                               ("", "true", False), ("true", "", False), ("", "", False),
                                               ("TRUE", "false", False), ("false", "unknown", False)):
                with self.subTest(job=name, required=required, proof=proof):
                    result = subprocess.run(["bash", "-e", "-c", script], capture_output=True,
                                            env=dict(os.environ, EXECUTION_REQUIRED=required, PROOF_REQUIRED=proof))
                    self.assertEqual(result.returncode == 0, accepted)

    def test_host_activation_installs_clippy_only_when_requested(self):
        action = (ROOT / ".github/actions/zk-exact-setup/action.yml").read_text()
        step = action.split("\n    - ")[2]
        script = textwrap.dedent(step.split("      run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            rustup = directory / "rustup"
            rustup.write_text('#!/bin/sh\nprintf "%s\\n" "$*" >> "$RUSTUP_TRACE"\n')
            rustup.chmod(0o755)
            for clippy, expected in (("false", ["show active-toolchain"]),
                                     ("true", ["show active-toolchain", "component add clippy"])):
                with self.subTest(clippy=clippy):
                    trace = directory / clippy
                    subprocess.run(["/bin/bash", "-e", "-c", script], check=True,
                                   env=dict(os.environ, PATH=tmp, RUSTUP_TRACE=str(trace), INSTALL_CLIPPY=clippy))
                    self.assertEqual(trace.read_text().splitlines(), expected)

    def test_trigger_paths_filters_equal_the_classifier(self):
        # The filter on main only spares a runner; it must never drop an input the classifier
        # keeps. The pull_request leg runs the short guards job alone and classifies nothing,
        # so its filter is the harness that job reads, and main's filter is a superset of it.
        workflow = ROOT / ".github/workflows/zk-exact-evaluator.yml"
        main = suite_paths("zk-exact-evaluator.yml")
        self.assertEqual(main, classifier_globs(selector.EXACT_PREFIXES, selector.EXACT_FILES))
        self.assertEqual(trigger_paths(workflow, "pull_request"), [
            "zk/sparql-evaluator/**",
            ".github/actions/zk-exact-setup/**",
            ".github/workflows/zk-exact-evaluator.yml",
            "bench/zk-bindings/**",
            "bench/differential-divergences.json",
            "crates/sparq-bench/src/fuzz.rs",
            "scripts/ci_exact_evaluator_evidence.py",
            "scripts/ci_exact_evaluator_paths.py",
            "scripts/tests/_workflow_trigger_paths.py",
            "scripts/tests/test_ci_exact_evaluator_evidence.py",
            "scripts/tests/test_ci_exact_evaluator_paths.py",
        ])
        self.assertLessEqual(set(trigger_paths(workflow, "pull_request")), set(main))
        self.assertEqual(trigger_paths(workflow, "merge_group"), [])

    def test_the_guards_job_is_the_only_pull_request_leg(self):
        jobs = workflow_jobs(EXACT_WORKFLOW)
        self.assertEqual(
            jobs["evaluator-guards"].split("    steps:\n", 1)[0].count("if:"), 1)
        self.assertIn(
            "    if: github.event_name == 'pull_request' && "
            "github.event.pull_request.draft != true\n", jobs["evaluator-guards"])
        for heavy in ("exact-evaluator", "guest-reproducibility"):
            self.assertIn("    if: github.event_name != 'pull_request'\n", jobs[heavy])
        # No toolchain, no cargo: the pull-request leg must stay seconds long.
        self.assertNotIn("zk-exact-setup", jobs["evaluator-guards"])
        self.assertNotIn("cargo ", jobs["evaluator-guards"])

    def test_detached_proof_tests_cover_native_zkrdf_changes(self):
        # Only the detached workspace exercises the full answer envelope budget, and
        # a pull request runs proof-methods.yml only for its own tree, so the filter on main
        # is what covers a change to a crate it depends on.
        answers = ROOT / "proof-methods/answers"
        native = (answers / _manifest(answers)["dependencies"]["sparq-zkrdf"]["path"]).resolve()
        paths = suite_paths("proof-methods.yml")
        # A later exclusion can cancel either required inclusion.
        self.assertEqual([path for path in paths if path.startswith("!")], [])
        self.assertIn(f"{native.relative_to(ROOT).as_posix()}/**", paths)
        self.assertIn("proof-methods/**", paths)

    def test_engine_changes_on_main_run_the_mpc_input_tests(self):
        paths = suite_paths("proof-methods.yml")
        closure = path_closure([ROOT / "proof-methods/mpc-input"])
        for crate in ("crates/sparq-core", "crates/sparq-engine", "crates/sparq-substrate"):
            self.assertIn((ROOT / crate).resolve(), closure)
            self.assertIn(f"{crate}/**", paths)

    def test_trigger_paths_never_returns_a_partial_list(self):
        with tempfile.TemporaryDirectory() as tmp:
            workflow = Path(tmp) / "workflow.yml"
            prefix = ("on:\n  push:\n    paths:\n      - 'proof-methods/**'\n"
                      "\n      # Keep reading after comments and blank lines.\n")
            workflow.write_text(prefix + '      - "!proof-methods/subdir/**"  # excluded\n'
                                "    branches:\n      - 'main'\n")
            self.assertEqual(trigger_paths(workflow, "push"),
                             ["proof-methods/**", "!proof-methods/subdir/**"])
            workflow.write_text(prefix + "      - crates/sparq-zkrdf/**\n")
            with self.assertRaisesRegex(ValueError, "unsupported push path entry"):
                trigger_paths(workflow, "push")
            workflow.write_text("on:\n  push:\n    paths: ['proof-methods/**']\n")
            with self.assertRaisesRegex(ValueError, "unsupported push paths list"):
                trigger_paths(workflow, "push")

    def test_every_execution_input_is_relevant(self):
        for path in EXACT_INPUTS:
            self.assertTrue(selector.relevant_path(path), path)

    def test_every_local_crate_in_the_evaluator_closure_is_relevant(self):
        # A hand list drifts: derive the evaluator's local crate closure from its manifests.
        closure = evaluator_path_closure()
        self.assertIn((ROOT / "vendor/spargebra-shim").resolve(), closure)
        self.assertIn((ROOT / "crates/sparq-query-protocol").resolve(), closure)
        missing = sorted(str(c.relative_to(ROOT)) for c in closure
                         if not selector.relevant_path(f"{c.relative_to(ROOT).as_posix()}/Cargo.toml"))
        self.assertEqual(missing, [], "evaluator inputs missing from EXACT_PREFIXES")

    def test_closure_resolves_inherited_workspace_path_dependencies(self):
        # `dep = { workspace = true }` resolves through the owning workspace root,
        # relative to that root, including deps inherited by a non-root member.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            def crate(rel, body):
                (root / rel).mkdir(parents=True, exist_ok=True)
                (root / rel / "Cargo.toml").write_text(body)
            crate(".", '[workspace]\nmembers = ["a"]\n'
                       '[workspace.dependencies]\nleaf = { path = "libs/leaf" }\n'
                       'r = { path = "libs/other", package = "renamed" }\n')
            crate("a", '[package]\nname = "a"\n[dependencies]\nleaf = { workspace = true }\n'
                       '[build-dependencies]\nr = { workspace = true }\n')
            crate("libs/leaf", '[package]\nname = "leaf"\n')
            crate("libs/other", '[package]\nname = "renamed"\n')
            crate("seed", '[package]\nname = "seed"\nworkspace = ".."\n'
                          '[dependencies]\na = { path = "../a" }\n')
            closure = path_closure([root / "seed"])
            for rel in ("a", "libs/leaf", "libs/other"):
                self.assertIn((root / rel).resolve(), closure, rel)

    def test_unknown_scope_is_an_error_not_a_skip(self):
        # An empty diff never consults relevant_path, so the scope is checked first.
        with patch.object(selector.subprocess, "run", side_effect=[completed(), completed()]):
            with self.assertRaisesRegex(ValueError, "unknown selection scope"):
                selector.requires_execution("merge_group", BASE, HEAD, "registry")
        with self.assertRaisesRegex(ValueError, "unknown selection scope"):
            selector.relevant_path("Cargo.toml", "proof")

    def test_explicit_irrelevant_diff_only_skips_heavy_steps(self):
        with patch.object(selector.subprocess, "run", side_effect=[
            subprocess.CompletedProcess([], 0),
            subprocess.CompletedProcess([], 0, b"docs/design.md\0site/page.tsx\0"),
        ]) as run:
            self.assertFalse(selector.requires_execution("merge_group", BASE, HEAD))
            self.assertIn("--no-renames", run.call_args.args[0])

    def test_relevant_deletion_or_rename_requires_execution(self):
        with patch.object(selector.subprocess, "run", side_effect=[
            subprocess.CompletedProcess([], 0),
            subprocess.CompletedProcess([], 0, b"zk/sparql-evaluator/model/src/lib.rs\0docs/moved.txt\0"),
        ]):
            self.assertTrue(selector.requires_execution("pull_request", BASE, HEAD))

    def test_failed_or_truncated_diff_requires_execution(self):
        for outcome in [subprocess.CalledProcessError(1, "git"),
                        subprocess.TimeoutExpired("git", 60),
                        subprocess.CompletedProcess([], 0, b"docs/design.md")]:
            with patch.object(selector.subprocess, "run", side_effect=[
                subprocess.CompletedProcess([], 0), outcome,
            ]):
                self.assertTrue(selector.requires_execution("merge_group", BASE, HEAD))

    def test_failed_fetch_and_missing_context_require_execution(self):
        with patch.object(selector.subprocess, "run", side_effect=OSError()):
            self.assertTrue(selector.requires_execution("push", BASE, HEAD))
        with patch.object(selector.subprocess, "run") as run:
            for event, base, head in [("pull_request", "", HEAD), ("push", "0" * 40, HEAD),
                                      ("merge_group", BASE, "--bad"), ("workflow_dispatch", "", "")]:
                self.assertTrue(selector.requires_execution(event, base, head))
            run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
