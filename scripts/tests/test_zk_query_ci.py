#!/usr/bin/env python3
"""Behavioral controls for the hosted and dispatch query profiles."""
import importlib.util
from collections import Counter
import contextlib
import copy
import functools
import io
import json
import os
from pathlib import Path
import shlex
import sys
import tempfile
import time
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "scripts/tests")]
from _yaml_seam import yaml_or_local_skip  # noqa: E402
import zk_query_ci as profile

spec = importlib.util.spec_from_file_location("query_gate_checker", ROOT / "scripts/check-zk-toolchain-gate.py")
gate = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = gate
spec.loader.exec_module(gate)

# The static checks read every ZK test file. The tests here vary only the ledger.
static_findings = functools.cache(gate.static_findings)

REPEATED_SCAN_TESTS = (
    "ops_core_scan_tests::repeated_scan_variable_retains_the_first_position_payload",
    "ops_core_scan_tests::repeated_scan_variable_rejects_the_later_position_payload",
    "ops_closed_plan_tests::default_scan_keeps_the_first_position_of_a_repeated_variable",
    "ops_closed_plan_tests::graph_scan_keeps_the_first_position_of_a_repeated_variable",
    "ops_closed_plan_tests::substitution_scan_keeps_the_first_position_payload",
    "ops_closed_plan_tests::substitution_scan_rejects_the_later_position_payload",
)
OPENING_AND_EXPRESSION_TESTS = (
    "suite_metadata_tests::digest_default_graph_is_canonical",
    "suite_metadata_tests::digest_opening_authenticates_the_same_signed_tree",
    "suite_metadata_tests::digest_opening_cannot_change_a_term",
    "suite_metadata_tests::digest_opening_cannot_change_a_term_kind",
    "suite_metadata_tests::digest_padding_row_is_canonical",
    "suite_metadata_tests::digest_predicate_must_be_an_iri",
    "suite_metadata_tests::digest_subject_cannot_be_the_default_graph",
    "expr_tests::capacity_and_error_channels_remain_distinct",
    "expr_tests::conditional_and_coalesce",
    "expr_tests::empty_membership_capacity_root_rejected",
    "expr_tests::literal_dispatch_matches_recommendation",
    "expr_binding_tests::bind_error_is_unbound",
    "expr_binding_tests::computed_numeric_canonical_lexical",
)


class QueryPrivacyDocs(unittest.TestCase):
    def test_native_readme_keeps_answer_and_row_bound_disclosures(self):
        readme = ROOT / "crates/sparq-zk-query/README.md"
        paragraphs = readme.read_text().split("\n\n")
        policy = next((p for p in paragraphs if "`Compiler::with_bucket_policy`" in p), "")
        self.assertIn(
            "Successive answers can reveal additional information even with one approved bucket vector",
            " ".join(policy.split()),
        )
        target = "../../skills/zk-query-proofs/references/query-method-contracts.md"
        self.assertIn(f"]({target}#holder-row-bucket-policy)", policy)
        self.assertIn("### Holder row bucket policy", (readme.parent / target).read_text().splitlines())


def operator_cases():
    for op in profile.OPERATORS:
        module = "ops_closed_join" if op == "join" else "ops_core_tests"
        for case in ("honest", "missing", "extra", "reordered", "padding", "overflow"):
            yield f"{module}::{op}_{case}"
    for name in profile.ROWS_CONTRACTS:
        module = "ops_closed_join" if name.startswith("rows_join_") else "ops_core_tests"
        yield f"{module}::{name}"


class QueryWorkflowContracts(unittest.TestCase):
    def setUp(self):
        yaml = yaml_or_local_skip(whole_file=False)
        self.doc = yaml.safe_load((ROOT / ".github/workflows/zk-toolchain.yml").read_text())
        self.jobs = self.doc["jobs"]

    def test_required_steps_are_unique_and_verification_is_last(self):
        required = {"Run": {"run": "run"}, "Verify": {"run": "verify"}}
        run, verify = ({"name": name, **fields} for name, fields in required.items())
        job = {"env": {gate.LEDGER_ENV: gate.query_ledger("hosted")}}
        for steps, errors in [
            ([run, verify], []),
            ([run, run, verify], ["required query step changed: Run"]),
            ([verify, run], ["query verification must be last"]),
        ]:
            with self.subTest(steps=steps):
                job["steps"] = steps
                self.assertEqual(
                    gate.check_query_steps("example", {}, job, "hosted", required),
                    [gate.Finding("example", "D", error) for error in errors],
                )

    def test_hosted_job_depends_on_forge(self):
        job = self.jobs["query-hosted"]
        self.assertEqual(gate.check_hosted_job(self.doc, job), [])
        job["needs"] = "query-package"
        self.assertEqual(gate.check_hosted_job(self.doc, job), [
            gate.Finding("query-hosted", "D", "query execution condition or dependency changed")
        ])

    def test_record_verification_uses_the_matching_profile_and_attempt(self):
        for name, job in [("full", "query-full"), ("representative", "query-agreement")]:
            with self.subTest(profile=name):
                command = gate.verify_records(name)
                ledger = ("${{ github.workspace }}/.zk-query-" + name
                          + "-${{ github.run_id }}-${{ github.run_attempt }}.txt")
                self.assertEqual(shlex.split(command), [
                    "python3", "scripts/check-zk-toolchain-gate.py", "--verify-ledger", ledger,
                    "--profile", "query-" + name, "--evidence", "${{ github.workspace }}/.zk-query-evidence",
                ])
                self.assertEqual(self.jobs[job]["steps"][-1]["run"], command)

    def test_matrix_must_include_the_final_shard(self):
        job = self.jobs["query-shard"]
        count = profile.FULL_SHARDS
        args = ("query-shard", self.doc, job, "full", count, "", gate.QUERY_SWEEP, "zk-query-evidence")
        self.assertEqual(gate.check_matrix_job(*args), [])
        job["strategy"]["matrix"]["shard"].pop()
        self.assertEqual(gate.check_matrix_job(*args), [
            gate.Finding("query-shard", "D", f"the matrix must run all {count} shards to the end")
        ])

    def test_aggregate_reads_all_shards(self):
        job = self.jobs["query-full"]
        args = ("query-full", self.doc, job, "full", profile.FULL_SHARDS, "query-shard", "", "",
                "full", f"always() && {gate.QUERY_SWEEP} && inputs.full_query_only == ''", "zk-query-evidence")
        self.assertEqual(gate.check_aggregate_job(*args), [])
        download = next(s for s in job["steps"] if s.get("uses", "").startswith("actions/download-artifact@"))
        download["with"]["pattern"] = "zk-query-evidence-1"
        self.assertEqual(gate.check_aggregate_job(*args), [
            gate.Finding("query-full", "D", "the aggregate must read the records of every shard")
        ])

    def test_sweep_and_subset_labels_describe_their_scope(self):
        policy = gate.query_policy(ROOT)
        for check, job, label, message in [
            (gate.check_full_jobs, "query-full", "Partial results",
             "only a partial run may, and must, call itself partial"),
            (gate.check_representative_jobs, "query-agreement", "Agreement",
             "a representative run must call itself a subset"),
        ]:
            with self.subTest(job=job):
                jobs = copy.deepcopy(self.jobs)
                self.assertEqual(check(policy, self.doc, jobs), [])
                jobs[job]["name"] = label
                self.assertEqual(check(policy, self.doc, jobs), [gate.Finding(job, "D", message)])


class QueryProfiles(unittest.TestCase):
    def test_dependency_revision_and_checkout_match_the_lock(self):
        spec = importlib.util.spec_from_file_location("aliases", ROOT / "scripts/check-noir-dependency-aliases.py")
        aliases = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(aliases)
        checkout = Path("fixture")
        lock = {"example": {"tag": "v1", "commit": "abc"}}
        with mock.patch.object(aliases, "git", side_effect=["abc", ""]) as git:
            self.assertIsNone(aliases.check_lock(lock, "example", "v1", checkout))
            self.assertEqual(git.call_args_list, [
                mock.call(checkout, "rev-parse", "HEAD"),
                mock.call(checkout, "status", "--porcelain", "--untracked-files=all"),
            ])
        for tag, replies, message in [
            ("v2", [], "dependency is not locked: example v2"),
            ("v1", ["def"], "dependency commit differs from the lock: example v1"),
            ("v1", ["abc", " M manifest"], "dependency checkout has changed files: fixture"),
        ]:
            with self.subTest(message=message), mock.patch.object(aliases, "git", side_effect=replies):
                with self.assertRaises(ValueError) as error:
                    aliases.check_lock(lock, "example", tag, checkout)
                self.assertEqual(str(error.exception), message)

    def test_hosted_keeps_authentication_and_native_verification(self):
        required = {
            "tests/execution.rs::indexed_scan_hints_execute_in_each_witness_layout",
            "tests/execution.rs::repeated_scan_variable_keeps_the_first_position_payload",
            "tests/proofs.rs::native_proof_reconstructs_inputs_and_consumes_only_after_acceptance",
            "tests/proofs.rs::ecdsa_prepared_shape_and_signed_lexical_forms",
            "tests/proofs.rs::holder_keeps_interpreter_capacity_details_local",
            "tests/proofs.rs::minimum_row_bucket_retains_the_exact_native_key",
            "tests/authentication.rs::suite_program_checks_authentication_membership_keys_and_credential_limits",
            "tests/authentication.rs::suite_constant_scan_preserves_literal_identity",
            "tests/authentication.rs::read_site_keys_bind_complete_consumer_inputs_and_lexical_openings",
            "tests/authentication.rs::canonical_envelope_executes_complete_private_evidence_and_policy_controls",
            "tests/authentication.rs::converted_credential_view_cannot_be_witnessed_or_constructed",
            "tests/property_paths.rs::authenticated_paths_use_the_reserved_issuer_graph_only_in_graph_scope",
        }
        self.assertEqual(set(profile.HOSTED_TESTS), required)
        self.assertNotIn(profile.AGREEMENT, required)  # Representative and full units run it.
        hosted = profile.steps(ROOT, "hosted")
        selected = [cmd for cmd, _ in hosted if "--exact" in cmd]
        self.assertEqual({cmd[cmd.index("--test") + 2] for cmd in selected},
                         {ident.rsplit("::", 1)[1] for ident in required})
        for cmd in selected:
            self.assertIn("--include-ignored", cmd)
            self.assertIn("--test-threads=1", cmd)

    def test_single_cpu_tests_each_run_once_and_a_failure_is_raised(self):
        import contextlib
        import io
        import os
        import subprocess
        live = [cmd for cmd, _ in profile.steps(ROOT, "hosted") if "--exact" in cmd]
        self.assertTrue(live and all(profile.single_cpu(cmd) for cmd in live))
        self.assertFalse(any(profile.single_cpu(cmd) for cmd, _ in profile.steps(ROOT, "hosted") if cmd not in live))
        with tempfile.TemporaryDirectory() as tmp:
            script = "import os, sys; open(sys.argv[1], 'a').write(f'{len(os.sched_getaffinity(0))}\\n'); sys.exit(int(sys.argv[2]))"
            for failing in (None, 0, 5):
                with self.subTest(failing=failing), contextlib.redirect_stdout(io.StringIO()):
                    outputs = [Path(tmp) / f"{failing}-{i}" for i in range(6)]
                    commands = [([sys.executable, "-c", script, str(path), str(int(i == failing))], ROOT)
                                for i, path in enumerate(outputs)]
                    before = os.sched_getaffinity(0)
                    if failing is None:
                        profile.run_pinned(commands, dict(os.environ), ROOT)
                    else:
                        with self.assertRaises(subprocess.CalledProcessError):
                            profile.run_pinned(commands, dict(os.environ), ROOT)
                    self.assertEqual([path.read_text() for path in outputs], ["1\n"] * 6)
                    self.assertEqual(os.sched_getaffinity(0), before)

    def test_single_cpu_tests_are_named_before_they_start(self):
        import contextlib
        import io
        import subprocess
        from unittest import mock
        log, before = io.StringIO(), []

        def start(command, **_):
            before.append(f"Running . {command[0]}\n" in log.getvalue())
            return subprocess.CompletedProcess(command, 0, f"{command[0]} said this\n")

        with contextlib.redirect_stdout(log), mock.patch.object(subprocess, "run", start):
            profile.run_pinned([(["one"], ROOT), (["two"], ROOT)], {}, ROOT)
        self.assertEqual(before, [True, True])
        for name in ("one", "two"):
            self.assertIn(f"Running . {name}\n{name} said this\n", log.getvalue())

    def test_hosted_checks_program_wiring_and_ground_ask(self):
        self.assertIn((["python3", "bench/zk-paper/assurance/run.py", "checks", "--wiring"], ROOT),
                      profile.steps(ROOT, "hosted"))
        self.assertIn("scan_ground_ask_requires_a_live_empty_mapping", profile.ROWS_CONTRACTS)

    def test_dependency_alias_audit_follows_committed_manifest_loading(self):
        for commands in (profile.steps(ROOT, "hosted"), profile.common_steps(ROOT)):
            load = commands.index((["nargo", "check"], ROOT / "zk/noir-query/core"))
            audit = next(i for i, (cmd, _) in enumerate(commands) if "scripts/check-noir-dependency-aliases.py" in cmd)
            self.assertLess(load, audit)

    def test_default_host_tests_defer_every_live_body_explicitly(self):
        live = profile.live_tests(ROOT)
        for cmd, _ in profile.steps(ROOT, "hosted"):
            if cmd[:2] != ["cargo", "test"] or "--exact" in cmd:
                continue
            skipped = {cmd[i + 1] for i, word in enumerate(cmd) if word == "--skip"}
            self.assertEqual(skipped, {ident.rsplit("::", 1)[1] for ident in live})
            self.assertNotIn("--include-ignored", cmd)

    def test_full_units_cover_every_live_body_the_core_and_the_host_tests(self):
        units = profile.full_units(ROOT)
        live = profile.live_tests(ROOT)
        self.assertEqual({u.ident for u in units if u.kind in {"live", "cases"} and not u.features}, live)
        ordered = {u.ident for u in units if u.kind == "live" and u.features}
        self.assertEqual(ordered, {i for i in live if profile.default_run(ROOT, i)})
        self.assertTrue(ordered and ordered < live)
        for kind, parts in (("noir", profile.NOIR_PARTS), ("common", 1)):
            self.assertEqual([u.part for u in units if u.kind == kind], [(i, parts) for i in range(1, parts + 1)])
        self.assertEqual([u.features for u in units if u.kind == "host"], ["", "ordered-json"])
        for name in ("full", "unknown"):
            with self.assertRaises(ValueError):
                profile.steps(ROOT, name)

    def test_hosted_core_keeps_every_operator_contract_case(self):
        names = [f"sparq_noir_query_core {name}" for name in operator_cases()]
        names += ["sparq_noir_query_core ops_core_reads::reads_check_every_active_input_row"]
        names += [f"sparq_noir_query_core ops_core_scan_tests::{name}" for name in profile.INDEXED_SCAN_CONTRACTS]
        names += [f"sparq_noir_query_core {name}" for name in REPEATED_SCAN_TESTS + OPENING_AND_EXPRESSION_TESTS]
        self.assertEqual(profile.check_noir_listing("\n".join(names)), len(names))
        for missing in range(len(names)):
            with self.subTest(missing=missing), self.assertRaises(ValueError):
                profile.check_noir_listing("\n".join(names[:missing] + names[missing + 1:]))
        with self.assertRaises(ValueError):
            profile.check_noir_listing("")

    def test_hosted_core_runs_opening_and_expression_controls(self):
        core = ROOT / "zk/noir-query/core"
        command, = (cmd for cmd, cwd in profile.steps(ROOT, "hosted")
                    if cwd == core and cmd[:2] == ["nargo", "test"])
        for name in OPENING_AND_EXPRESSION_TESTS:
            with self.subTest(name=name):
                self.assertTrue(any(selected in name for selected in command[4:]), command)

    def test_hosted_noir_filters_reach_every_declared_contract(self):
        names = set(operator_cases())
        names |= {f"ops_core_scan_tests::{name}" for name in profile.INDEXED_SCAN_CONTRACTS}
        names.update(REPEATED_SCAN_TESTS)
        for name in names:
            self.assertTrue(any(selected in name for selected in profile.NOIR_FILTERS), name)

    def test_hosted_indexed_scan_rejections_cannot_disappear(self):
        expected = {
            "indexed_scan_rejects_a_dropped_match",
            "indexed_scan_rejects_a_constant_match_in_output_padding",
            "indexed_scan_rejects_an_extra_row",
            "indexed_scan_rejects_a_wrong_payload_source",
            "indexed_scan_rejects_a_later_source_with_consistent_payload",
            "indexed_scan_rejects_wrong_but_inverse_hints",
            "indexed_scan_accepts_zero_output_capacity_without_matches",
            "indexed_scan_rejects_a_match_with_zero_output_capacity",
            "indexed_scan_rejects_an_extra_row_with_an_empty_dataset",
            "indexed_scan_rejects_a_later_source_after_nonmatching_rows",
            "indexed_scan_rejects_a_repeated_variable_mismatch_with_the_correct_projection",
        }
        self.assertEqual(set(profile.INDEXED_SCAN_CONTRACTS), expected)
        names = set(operator_cases())
        names.add("ops_core_reads::reads_check_every_active_input_row")
        names.update(REPEATED_SCAN_TESTS + OPENING_AND_EXPRESSION_TESTS)
        guards = {f"ops_core_scan_tests::{name}" for name in expected}
        names |= guards
        self.assertEqual(profile.check_noir_listing("\n".join(f"sparq_noir_query_core {n}" for n in names)), len(names))
        for guard in guards:
            with self.subTest(guard=guard), self.assertRaises(ValueError):
                profile.check_noir_listing("\n".join(f"sparq_noir_query_core {n}" for n in names - {guard}))

    def test_ledger_profiles_partition_the_real_inventory(self):
        trees = gate.collect(ROOT)
        sites, failures = gate.inventory(trees)
        self.assertFalse(failures)
        all_keys = gate.profile_keys(ROOT, sites, "all")
        estate = gate.profile_keys(ROOT, sites, "estate")
        full = gate.profile_keys(ROOT, sites, "query-full")
        hosted = gate.profile_keys(ROOT, sites, "query-hosted")
        package = gate.profile_keys(ROOT, sites, "query-package")
        representative = gate.profile_keys(ROOT, sites, "query-representative")
        self.assertEqual(len(representative), 1)
        self.assertLess(representative, full)
        self.assertFalse(representative & hosted)
        self.assertTrue(full and hosted)
        self.assertFalse(estate & full)
        self.assertFalse(package & (estate | full))
        self.assertEqual(estate | full | package, all_keys)
        self.assertLessEqual(hosted, full)
        self.assertEqual(len(hosted), len(profile.HOSTED_TESTS))
        with self.assertRaises(ValueError):
            gate.profile_keys(ROOT, sites, "unknown")

    def test_dispatch_condition_and_ledger_steps_cannot_be_weakened(self):
        yaml = yaml_or_local_skip(whole_file=False)
        document = yaml.safe_load((ROOT / ".github/workflows/zk-toolchain.yml").read_text())
        self.assertFalse(gate.check_query_workflow(ROOT, document))
        for name in ("query-hosted", "query-shard", "query-agreement-shard"):
            for kind in ("DEV", "TEST"):
                self.assertEqual(document["jobs"][name]["env"][f"CARGO_PROFILE_{kind}_DEBUG"], "0")

        def mutate(label, name, change):
            changed = copy.deepcopy(document)
            change(changed["jobs"], changed["jobs"][name])
            with self.subTest(label, job=name):
                self.assertTrue(gate.check_query_workflow(ROOT, changed))

        def step(job, name):
            return next(s for s in job["steps"] if s.get("name") == name)

        jobs = ("query-hosted", "query-shard", "query-full", "query-partial", "query-agreement-shard", "query-agreement")
        for name in jobs:
            mutate("removed", name, lambda jobs, job, name=name: jobs.pop(name))
            mutate("job failure ignored", name, lambda _, job: job.update({"continue-on-error": True}))
            mutate("step failure ignored", name, lambda _, job: job["steps"][-2].update({"continue-on-error": True}))
            mutate("conditional verification", name, lambda _, job: job["steps"][-1].update({"if": "always()"}))
            mutate("swallowed verification", name, lambda _, job: job["steps"][-1].update(run=job["steps"][-1]["run"] + " || true"))
            mutate("verification not last", name, lambda _, job: job["steps"].append({"run": "true"}))
            mutate("no ledger", name, lambda _, job: job["env"].clear())
            mutate("other condition", name, lambda _, job: job.update({"if": "success()"}))
            mutate("other shell", name, lambda _, job: job["steps"][-2].update(shell="python"))
        for name in jobs[1:]:
            mutate("case selection", name, lambda _, job: job["env"].update(SPARQ_QUERY_CASE_PART="1/2"))
        mutate("hosted runs the wrong profile", "query-hosted",
               lambda _, job: step(job, "Run hosted query profile").update(run="python3 scripts/zk_query_ci.py full"))
        for shard, count in (("query-shard", profile.FULL_SHARDS), ("query-agreement-shard", profile.REPRESENTATIVE_SHARDS)):
            mutate("a missing shard", shard, lambda _, job: job["strategy"]["matrix"]["shard"].pop())
            mutate("an excluded shard", shard, lambda _, job: job["strategy"]["matrix"].update(exclude=[{"shard": 1}]))
            mutate("fail fast", shard, lambda _, job: job["strategy"].pop("fail-fast"))
            mutate("another shard count", shard, lambda _, job, count=count: step(job, "Run query shard").update(
                run=step(job, "Run query shard")["run"].replace(f"/{count}", f"/{count + 1}")))
            mutate("a fixed selection", shard, lambda _, job: job["env"].update(QUERY_ONLY="common"))
            mutate("records of other runs", shard, lambda _, job: step(
                job, "Restore the completed units of an earlier attempt")["with"].update({"run-id": "1"}))
            mutate("unpublished records", shard, lambda _, job: step(job, "Upload query shard evidence").pop("if"))
            mutate("conditional tools", shard, lambda _, job: next(
                s for s in job["steps"] if s.get("uses") == "./.github/actions/noir-toolchain").update({"if": "false"}))
        for name, matrix, prefix in (("query-full", "query-shard", "zk-query-evidence"),
                                     ("query-partial", "query-shard", "zk-query-evidence"),
                                     ("query-agreement", "query-agreement-shard", "zk-query-agreement-evidence")):
            mutate("no dependency on the matrix", name, lambda _, job: job.pop("needs"))
            mutate("ignored matrix result", name, lambda _, job, matrix=matrix: step(job, "Merge query shard evidence").update(
                run=step(job, "Merge query shard evidence")["run"].replace("${{ needs." + matrix + ".result }}", "success")))
            mutate("one shard's records", name, lambda _, job, prefix=prefix: step(
                job, "Download query shard evidence")["with"].update(pattern=prefix + "-1"))
        for name in ("query-agreement-shard", "query-agreement"):
            mutate("a subset that hides it", name, lambda _, job: job.update(name="Noir query compiler agreement"))
            mutate("the ledger of the sweep", name, lambda _, job: job["env"].update(
                SPARQ_ZK_LIVE_LEDGER=job["env"]["SPARQ_ZK_LIVE_LEDGER"].replace("representative", "full")))
        mutate("a subset in place of the sweep", "query-shard", lambda _, job: step(job, "Run query shard").update(
            run=step(job, "Run query shard")["run"].replace(" full ", " representative ")))
        mutate("records that reach the sweep", "query-agreement-shard", lambda _, job: step(
            job, "Upload query shard evidence")["with"].update(name="zk-query-evidence-${{ matrix.shard }}"))
        mutate("a selection reported as full", "query-full", lambda jobs, _: jobs.update({"query-full": {
            **jobs["query-partial"], "name": "Noir query full contracts"}}))
        mutate("a partial run that hides it", "query-partial", lambda _, job: job.update(name="Noir query full contracts"))

    @mock.patch.object(gate, "static_findings", static_findings)
    def test_hosted_ledger_requires_every_entry_and_completion(self):
        yaml_or_local_skip(whole_file=False)
        sites, failures = gate.inventory(gate.collect(ROOT))
        self.assertFalse(failures)
        keys = sorted(gate.profile_keys(ROOT, sites, "query-hosted"))
        complete = gate._ledger_lines(keys)
        with tempfile.TemporaryDirectory() as tmp:
            ledger = Path(tmp) / "ledger.txt"
            for lines, selected, expected in (
                (complete, "query-hosted", 0),
                (complete, "query-full", 1),  # No work unit records.
                (complete, "estate", 1),
                (complete[:-1], "query-hosted", 1),
                (complete[1:], "query-hosted", 1),
                (complete + ["enter crates/sparq-zk-query/tests/absent.rs:1"], "query-hosted", 1),
            ):
                ledger.write_text("\n".join(lines) + "\n")
                with self.subTest(selected=selected, lines=lines), contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(gate.verify_ledger(ROOT, ledger, selected), expected)


def complete_records(commit):
    """Synthetic records of a run in which every selected test and case passed."""
    units = profile.full_units(ROOT)
    passing = sorted(profile.passing_cases(ROOT))
    largest = max(profile.FAMILY_SIZES, key=profile.FAMILY_SIZES.get)
    programs = [f"{n:064x}=" + ",".join(passing[n::profile.PROGRAMS]) for n in range(profile.PROGRAMS)]
    listing = sorted(f"{path.stem}::{name}" for path in (ROOT / profile.CORE / "src").rglob("*.nr")
                     for name in profile.noir_test_names(path.read_text()))
    sites, _ = gate.inventory(gate.collect(ROOT))
    keys = {site.ident: site.key for site in sites}
    live = profile.live_tests(ROOT)
    records = {}
    shards = {u.id: i for i, shard in enumerate(profile.partition(units, profile.FULL_SHARDS), 1) for u in shard}
    for unit in units:
        record = {"unit": unit.id, "shard": f"{shards[unit.id]}/{profile.FULL_SHARDS}", "commit": commit, "status": "passed"}
        if unit.ident:
            key = keys["sparq-zk-query/" + unit.ident]
            record["ledger"] = [f"enter {key}", f"complete {key}"]
        if unit.kind in {"cases", "js"}:
            scope = (programs if unit.kind == "js" or unit.ident == profile.AGREEMENT else passing if unit.ident == largest
                     else [f"other-{n}" for n in range(profile.families(ROOT)[unit.ident])])
            index, parts = unit.part
            record["cases"] = {"part": f"{index}/{parts}", "scope": scope, "passed": scope[index - 1::parts]}
        elif unit.kind == "noir":
            record |= {"listing": listing, "passed": [n for n in listing if profile.noir_part(n, unit.part[1]) == unit.part[0]]}
        elif unit.kind == "host":
            deferred = [i for i in live if not unit.features or profile.default_run(ROOT, i)]
            record |= {"targets": {"tests/plan.rs": {"listed": ["a", "b"], "live": ["b"], "passed": ["a"]}}, "live": deferred}
        records[unit.id] = record
    return records


class ShardedFullProfile(unittest.TestCase):
    def test_the_partition_is_disjoint_complete_and_deterministic(self):
        units = profile.full_units(ROOT)
        everything = Counter(u.id for u in units)
        self.assertEqual(max(everything.values()), 1)
        for shards in (1, 2, 7, profile.FULL_SHARDS, len(units) + 5):
            with self.subTest(shards=shards):
                parts = profile.partition(units, shards)
                self.assertEqual(len(parts), shards)
                self.assertEqual(Counter(u.id for part in parts for u in part), everything)
                self.assertEqual(parts, profile.partition(profile.full_units(ROOT)[::-1], shards))
        selected = [profile.selected_units(ROOT, f"{i}/{profile.FULL_SHARDS}") for i in range(1, profile.FULL_SHARDS + 1)]
        self.assertEqual(selected, profile.partition(units, profile.FULL_SHARDS))
        weights = [sum(u.weight for u in part) for part in selected]
        self.assertLess(max(weights), 1.2 * min(weights))
        self.assertLessEqual(max(u.weight for u in units), 60)
        for invalid in ("", "0/2", "3/2", "1", "1/0", "a/b", "01/2", "1/2/3"):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                profile.parse_shard(invalid)

    def test_split_families_follow_the_source(self):
        sizes = profile.families(ROOT)
        self.assertLessEqual(set(profile.FAMILY_SIZES), set(sizes))
        self.assertNotIn(profile.AGREEMENT, sizes)
        units = profile.full_units(ROOT)
        for ident, count in sizes.items():
            parts = [u.part for u in units if u.ident == ident]
            self.assertEqual(parts, [(i, len(parts)) for i in range(1, len(parts) + 1)])
            self.assertLessEqual(len(parts), count)

    def test_a_selection_is_a_partition_of_the_matching_units(self):
        every = profile.selected_units(ROOT, None, "expression_corpus_private")
        self.assertTrue(every and all("expression_corpus_private" in u.id for u in every))
        parts = [profile.selected_units(ROOT, f"{i}/{profile.FULL_SHARDS}", "expression_corpus_private")
                 for i in range(1, profile.FULL_SHARDS + 1)]
        self.assertEqual(Counter(u for part in parts for u in part), Counter(every))
        with self.assertRaises(ValueError):
            profile.selected_units(ROOT, None, "no such unit")

    def test_case_evidence_is_parsed_strictly(self):
        self.assertEqual(profile.read_cases("part 1/2\nscope a\nscope b\npassed a\n"),
                         {"part": "1/2", "scope": ["a", "b"], "passed": ["a"]})
        for text in ("", "scope a\n", "part 1/1\nskipped a\n", "part 1/1\nscope a b\n", "part 1/1\n\n"):
            with self.subTest(text=text), self.assertRaises(ValueError):
                profile.read_cases(text)


class FullEvidence(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.records = complete_records("revision")

    def write(self, directory, records):
        units = {u.id: u for u in profile.full_units(ROOT)}
        for name, record in records.items():
            folder = Path(directory) / record["shard"].split("/")[0]
            folder.mkdir(exist_ok=True)
            (folder / f"{units[name].slug}.json").write_text(json.dumps(record))

    def problems(self, records, shard=None, only=None):
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()):
            self.write(tmp, records)
            return profile.check_evidence(ROOT, Path(tmp), "revision", shard, only)[0]

    def test_split_cases_preserve_order_and_report_a_repeated_case(self):
        units = [profile.Unit(key, "cases", 1, "sample") for key in ("left", "right")]
        records = {key: {"cases": {"scope": ["a", "b"], "passed": [case]}}
                   for key, case in [("left", "b"), ("right", "a")]}
        sizes = {"sample": 2}
        self.assertEqual(profile.check_parts(units, records, sizes), ([], {"sample": ["b", "a"]}))
        records["right"]["cases"]["passed"] = ["b"]
        self.assertEqual(profile.check_parts(units, records, sizes), (
            ["sample: the parts do not add up to one scope"], {"sample": ["b", "b"]},
        ))

    def test_inventory_distinguishes_the_two_host_profiles(self):
        units = profile.full_units(ROOT)
        self.assertEqual(profile.check_inventory(ROOT, units, self.records), [])
        for name, message in [
            ("default", "the host run deferred something other than the live inventory"),
            ("ordered-json", "the ordered-json run deferred something other than its live tests"),
        ]:
            with self.subTest(name=name):
                key = "host:" + name
                changed = {**self.records, key: {**self.records[key], "live": ["extra"]}}
                self.assertEqual(profile.check_inventory(ROOT, units, changed), [message])

    def test_complete_records_are_accepted(self):
        self.assertEqual(self.problems(self.records), [])

    def test_every_omission_is_reported(self):
        part = next(u.id for u in profile.full_units(ROOT) if u.kind == "cases" and u.part == (2, 24))
        agreement = next(u.id for u in profile.full_units(ROOT) if u.ident == profile.AGREEMENT)
        largest = part.split("#")[0]

        def drop_case(records):
            # Every part agrees on a scope that lost one passing case.
            for name, record in records.items():
                if name.startswith(largest):
                    scope = record["cases"]["scope"][1:]
                    index, parts = map(int, record["cases"]["part"].split("/"))
                    record["cases"] |= {"scope": scope, "passed": scope[index - 1::parts]}

        def drop_program(records):
            for name, record in records.items():
                if name.startswith("js-agreement"):
                    scope = record["cases"]["scope"][1:]
                    index, parts = map(int, record["cases"]["part"].split("/"))
                    record["cases"] |= {"scope": scope, "passed": scope[index - 1::parts]}

        def drop_noir(records):
            for record in records.values():
                if "listing" in record:
                    lost = record["listing"][5]
                    record["listing"] = [n for n in record["listing"] if n != lost]
                    record["passed"] = [n for n in record["passed"] if n != lost]

        changes = {
            "no record": lambda r: r.pop("common"),
            "failed": lambda r: r["common"].update(status="failed"),
            "not run": lambda r: r["common"].update(status="not run"),
            "another revision": lambda r: r["common"].update(commit="other"),
            "a case that did not run": lambda r: r[part]["cases"]["passed"].pop(),
            "another part's cases": lambda r: r[part]["cases"].update(part="1/24"),
            "no case passed": lambda r: r[part]["cases"].update(passed=[]),
            "no case evidence": lambda r: r[part].pop("cases"),
            "a different scope": lambda r: r[part]["cases"]["scope"].append("another"),
            "a passing case outside every scope": drop_case,
            "a program in no JavaScript part": drop_program,
            "an uncompared program": lambda r: r[agreement]["cases"]["passed"].pop(),
            "a Noir test in no listing": drop_noir,
            "a Noir test that did not run": lambda r: r["noir-core#01/12"]["passed"].pop(),
            "a host test that did not run": lambda r: r["host:default"]["targets"]["tests/plan.rs"].update(passed=[]),
            "a host test deferred without a live unit": lambda r: r["host:default"]["live"].append("tests/plan.rs::a"),
            "no completion": lambda r: r[agreement]["ledger"].pop(),
            "no entry": lambda r: r[agreement]["ledger"].pop(0),
            "another test's ledger": lambda r: r[agreement].update(ledger=["enter x.rs:1", "complete x.rs:1"]),
        }
        for label, change in changes.items():
            records = copy.deepcopy(self.records)
            change(records)
            with self.subTest(label):
                self.assertTrue(self.problems(records))

    def test_foreign_duplicate_and_unreadable_records_are_reported(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.write(tmp, self.records)
            extra = Path(tmp) / "extra.json"
            for text in (json.dumps(self.records["common"]), json.dumps({"unit": "unknown"}), "{", "[]"):
                extra.write_text(text)
                with self.subTest(text=text[:40]):
                    self.assertTrue(profile.check_evidence(ROOT, Path(tmp), "revision")[0])

    def run_main(self, directory, *args):
        output = io.StringIO()
        with mock.patch.object(sys, "argv", ["zk_query_ci.py", "aggregate", "--evidence", str(directory), *args]), \
             mock.patch.object(profile, "revision", return_value="revision"), \
             mock.patch.dict(os.environ, {"SPARQ_ZK_LIVE_LEDGER": str(Path(directory) / "ledger.txt")}), \
             contextlib.redirect_stdout(output):
            os.environ.pop("GITHUB_STEP_SUMMARY", None)
            return profile.main(), output.getvalue()

    def test_the_aggregate_requires_every_shard_and_names_partial_runs(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.write(tmp, self.records)
            code, text = self.run_main(tmp)
            self.assertEqual(code, 0, text)
            self.assertIn("equals the complete full inventory", text)
            self.assertNotIn("PARTIAL", text)
            for arguments in (("--shard-result", "failure"), ("--shard-result", "cancelled"), ("--shards", "23")):
                with self.subTest(arguments):
                    self.assertEqual(self.run_main(tmp, *arguments)[0], 1)
        only = "^noir-core"
        chosen = copy.deepcopy({k: v for k, v in self.records.items() if k.startswith("noir-core")})
        for index, units in enumerate(profile.partition(profile.selected_units(ROOT, None, only), 24), 1):
            for unit in units:
                chosen[unit.id]["shard"] = f"{index}/24"
        with tempfile.TemporaryDirectory() as tmp:
            self.write(tmp, chosen)
            code, text = self.run_main(tmp, "--only", only)
            self.assertEqual(code, 0, text)
            self.assertIn("PARTIAL", text)
            self.assertNotIn("complete full inventory", text)
            self.assertEqual(self.run_main(tmp)[0], 1)

    @mock.patch.object(gate, "static_findings", static_findings)
    def test_the_gate_requires_records_for_the_full_ledger(self):
        # The gate loads its own copy of the policy, so patch what it returns.
        policy = {**gate.query_policy(ROOT), "revision": lambda _root: "revision"}

        def verify(ledger, *args, **env):
            output = io.StringIO()
            with mock.patch.object(gate, "query_policy", return_value=policy), mock.patch.dict(os.environ, env), \
                 contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
                return gate.verify_ledger(ROOT, ledger, "query-full", *args), output.getvalue()

        with tempfile.TemporaryDirectory() as tmp:
            records = Path(tmp) / "records"
            records.mkdir()
            self.write(records, self.records)
            ledger = Path(tmp) / "ledger.txt"
            lines = [line for record in self.records.values() for line in record.get("ledger", [])]
            ledger.write_text("\n".join(lines) + "\n")
            self.assertEqual(verify(ledger, records)[0], 0)
            self.assertEqual(verify(ledger)[0], 1)
            self.assertEqual(verify(ledger, records, "1/24")[0], 1)
            self.assertEqual(verify(ledger, records, SPARQ_QUERY_CASE_PART="1/2")[0], 1)
            ledger.write_text("\n".join(line for line in lines if line != lines[0]) + "\n")
            self.assertEqual(verify(ledger, records)[0], 1)

            shard = Path(tmp) / "shard"
            shard.mkdir()
            own = {k: v for k, v in self.records.items() if v["shard"] == "3/24"}
            self.write(shard, own)
            lines = [line for record in own.values() for line in record.get("ledger", [])]
            ledger.write_text("\n".join(lines) + "\n")
            self.assertEqual(verify(ledger, shard, "3/24")[0], 0)
            self.assertEqual(verify(ledger, shard, "4/24")[0], 1)
            self.assertEqual(verify(ledger, shard)[0], 1)
            ledger.write_text("\n".join(line for line in lines if line != lines[-1]) + "\n")
            self.assertEqual(verify(ledger, shard, "3/24")[0], 1)


class RepresentativeEvidence(unittest.TestCase):
    """The bounded selection is complete in itself and never counts as the sweep."""

    @classmethod
    def setUpClass(cls):
        sites, _ = gate.inventory(gate.collect(ROOT))
        key = next(s.key for s in sites if s.ident == "sparq-zk-query/" + profile.AGREEMENT)
        passing = sorted(profile.passing_cases(ROOT))
        scope = [f"{n:064x}={passing[2 * n]},{passing[2 * n + 1]}" for n in range(profile.REPRESENTATIVE_PROGRAMS)]
        cls.units = profile.representative_units(ROOT)
        cls.records = {}
        for index, shard in enumerate(profile.partition(cls.units, profile.REPRESENTATIVE_SHARDS), 1):
            for unit in shard:
                first, parts = unit.part
                cls.records[unit.id] = {
                    "unit": unit.id, "shard": f"{index}/{profile.REPRESENTATIVE_SHARDS}", "commit": "revision", "status": "passed",
                    "cases": {"part": f"representative:{first}/{parts}", "scope": scope, "passed": scope[first - 1::parts]},
                    **({"ledger": [f"enter {key}", f"complete {key}"]} if unit.ident else {})}

    def test_representative_inventory_needs_both_drivers(self):
        self.assertEqual(profile.check_representative(ROOT, self.units, self.records), [])
        for kind in ("js", "cases"):
            with self.subTest(kind=kind):
                units = [unit for unit in self.units if unit.kind == kind]
                self.assertEqual(profile.check_representative(ROOT, units, self.records),
                                 ["case evidence is missing for an agreement driver"])

    def check(self, records, *arguments):
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()):
            for number, record in enumerate(records.values()):
                (Path(tmp) / f"{number}.json").write_text(json.dumps(record))
            return profile.check_evidence(ROOT, Path(tmp), "revision", *arguments)[0]

    def test_both_drivers_run_every_part_in_some_shard(self):
        self.assertEqual({(u.kind, u.ident) for u in self.units}, {("cases", profile.AGREEMENT), ("js", "")})
        shards = profile.partition(self.units, profile.REPRESENTATIVE_SHARDS)
        self.assertEqual(Counter(u.id for shard in shards for u in shard), Counter(u.id for u in self.units))
        weights = [sum(u.weight for u in shard) for shard in shards]
        self.assertLess(max(weights), 1.3 * min(weights))
        self.assertFalse({u.id for u in self.units} & {u.id for u in profile.full_units(ROOT)})
        with self.assertRaises(ValueError):
            profile.selected_units(ROOT, None, "js", "representative")

    def test_complete_records_are_accepted_only_as_a_subset(self):
        self.assertEqual(self.check(self.records, None, None, "representative"), [])
        self.assertTrue(self.check(self.records))
        # Neither may the label of a bounded part pass for a part of the sweep.
        unit = next(u for u in profile.full_units(ROOT) if u.kind == "js")
        scope = [str(n) for n in range(profile.PROGRAMS)]
        index, parts = unit.part
        record = {"unit": unit.id, "status": "passed",
                  "cases": {"part": f"{index}/{parts}", "scope": scope, "passed": scope[index - 1::parts]}}
        profile.check_record(unit, record)
        record["cases"]["part"] = f"representative:{index}/{parts}"
        with self.assertRaises(ValueError):
            profile.check_record(unit, record)

    def test_every_omission_is_reported(self):
        native, js = (next(u.id for u in self.units if u.kind == kind) for kind in ("cases", "js"))

        def shrink(kinds):
            def change(records):
                for unit in self.units:
                    if unit.kind in kinds:
                        cases = records[unit.id]["cases"]
                        cases["scope"] = cases["scope"][1:]
                        cases["passed"] = cases["scope"][unit.part[0] - 1::unit.part[1]]
            return change

        def rename(records):
            for record in records.values():
                for name in ("scope", "passed"):
                    record["cases"][name] = [item + "-unknown" for item in record["cases"][name]]

        changes = {
            "no record": lambda r: r.pop(js),
            "failed": lambda r: r[native].update(status="failed"),
            "another revision": lambda r: r[native].update(commit="other"),
            "a part of the sweep": lambda r: r[js]["cases"].update(part="1/14"),
            "an uncompared program": lambda r: r[native]["cases"]["passed"].pop(),
            "a program in one driver only": shrink({"js"}),
            "programs of no passing case": rename,
            "no completion": lambda r: r[native]["ledger"].pop(),
        }
        for label, change in changes.items():
            records = copy.deepcopy(self.records)
            change(records)
            with self.subTest(label):
                self.assertTrue(self.check(records, None, None, "representative"))

    def test_the_aggregate_reports_a_subset(self):
        def aggregate(directory, *arguments):
            output = io.StringIO()
            with mock.patch.object(sys, "argv", ["zk_query_ci.py", "aggregate", "--evidence", str(directory), *arguments]), \
                 mock.patch.object(profile, "revision", return_value="revision"), \
                 mock.patch.dict(os.environ), contextlib.redirect_stdout(output):
                os.environ.pop("GITHUB_STEP_SUMMARY", None)
                os.environ.pop("SPARQ_ZK_LIVE_LEDGER", None)
                return profile.main(), output.getvalue()

        with tempfile.TemporaryDirectory() as tmp:
            for number, record in enumerate(self.records.values()):
                (Path(tmp) / f"{number}.json").write_text(json.dumps(record))
            bounded = ("--of", "representative", "--shards", str(profile.REPRESENTATIVE_SHARDS))
            code, text = aggregate(tmp, *bounded)
            self.assertEqual(code, 0, text)
            self.assertIn("SUBSET, not full evidence", text)
            self.assertNotIn("complete full inventory", text)
            self.assertEqual(aggregate(tmp, *bounded, "--shard-result", "failure")[0], 1)
            self.assertEqual(aggregate(tmp)[0], 1)

    @mock.patch.object(gate, "static_findings", static_findings)
    def test_the_gate_requires_the_records_and_one_completed_entry(self):
        policy = {**gate.query_policy(ROOT), "revision": lambda _root: "revision"}

        def verify(ledger, selected, *arguments):
            with mock.patch.object(gate, "query_policy", return_value=policy), \
                 contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                return gate.verify_ledger(ROOT, ledger, selected, *arguments)

        with tempfile.TemporaryDirectory() as tmp:
            records = Path(tmp) / "records"
            records.mkdir()
            for number, record in enumerate(self.records.values()):
                (records / f"{number}.json").write_text(json.dumps(record))
            ledger = Path(tmp) / "ledger.txt"
            lines = next(r["ledger"] for r in self.records.values() if "ledger" in r)
            ledger.write_text("\n".join(lines) + "\n")
            self.assertEqual(verify(ledger, "query-representative", records), 0)
            self.assertEqual(verify(ledger, "query-representative"), 1)
            self.assertEqual(verify(ledger, "query-full", records), 1)
            self.assertEqual(verify(ledger, "query-representative", records, "1/3"), 1)
            ledger.write_text(lines[0] + "\n")
            self.assertEqual(verify(ledger, "query-representative", records), 1)


class ShardExecution(unittest.TestCase):
    """The runner with small programs in place of the tests."""

    def run_units(self, scripts, workers=2, timeout=1.0, deadline=60, low_memory=0):
        class Fake(profile.Runner):
            LOW_MEMORY_KIB = low_memory

            def run_unit(self, unit, job):
                self.execute(job, ["bash", "-c", scripts[unit.id]], ROOT)
                return {}
        units = [profile.Unit(name, "common", 1) for name in scripts]
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()) as output:
            runner = Fake(ROOT, Path(tmp), "revision", "1/1", timeout, time.monotonic() + deadline)
            self.addCleanup(profile.shutil.rmtree, runner.work, True)
            runner.run(units, workers)
            self.assertFalse(runner.running)
            records, problems = profile.load_records(Path(tmp))
        self.assertEqual((set(records), problems), (set(scripts), []))
        return records, output.getvalue()

    def test_a_failure_does_not_stop_the_other_units(self):
        records, output = self.run_units({"a": "echo broken; exit 3", "b": "true", "c": "true"}, workers=1)
        self.assertEqual({k: r["status"] for k, r in records.items()}, {"a": "failed", "b": "passed", "c": "passed"})
        self.assertIn("broken", output)

    def test_a_unit_that_hangs_is_stopped_with_its_children(self):
        records, _ = self.run_units({"a": "sleep 300 & wait", "b": "true"}, timeout=0.02)
        self.assertEqual(records["b"]["status"], "passed")
        self.assertIn("timed out", records["a"]["error"])

    def test_the_deadline_records_units_that_did_not_run(self):
        records, _ = self.run_units({"a": "sleep 300", "b": "true"}, workers=1, deadline=1)
        self.assertIn("out of time", records["a"]["error"])
        self.assertEqual(records["b"]["status"], "not run")

    def test_low_memory_repeats_the_newest_unit_alone(self):
        with tempfile.TemporaryDirectory() as tmp:
            script = f"echo run >> {tmp}/%s; sleep 4"
            records, output = self.run_units({n: script % n for n in "ab"}, low_memory=10**12)
            self.assertEqual({r["status"] for r in records.values()}, {"passed"})
            runs = sorted(len((Path(tmp) / n).read_text().split()) for n in "ab")
        self.assertEqual(runs, [1, 2])
        self.assertIn("REPEAT ALONE", output)

    def test_no_unit_starts_beside_one_that_fills_the_memory(self):
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(profile.Runner, "START_MEMORY_KIB", 10**12):
            script = f"[ ! -e {tmp}/busy ] || exit 9; touch {tmp}/busy; sleep 1; rm {tmp}/busy"
            records, _ = self.run_units({n: script for n in "abc"}, timeout=2)
        self.assertEqual({r["status"] for r in records.values()}, {"passed"})

    def test_a_later_attempt_repeats_only_units_without_a_valid_record(self):
        recorded = {k: v for k, v in complete_records("revision").items() if k.startswith("noir-core")}
        recorded["noir-core#02/12"]["status"] = "failed"
        recorded["noir-core#03/12"]["commit"] = "other"
        recorded["noir-core#04/12"]["passed"].pop()
        del recorded["noir-core#05/12"]
        slugs = {u.id: u.slug for u in profile.full_units(ROOT)}
        for dirty, expected in ((False, 4), (True, 12)):
            with self.subTest(dirty=dirty), tempfile.TemporaryDirectory() as tmp, \
                 mock.patch.object(profile, "revision", return_value="revision"), \
                 mock.patch.object(profile, "modified", return_value=dirty), \
                 mock.patch.object(profile.Runner, "prepare"), \
                 mock.patch.object(profile.Runner, "run") as run, \
                 mock.patch.object(sys, "argv", ["zk_query_ci.py", "full", "--evidence", tmp, "--only", "^noir-core"]), \
                 contextlib.redirect_stdout(io.StringIO()):
                for name, record in recorded.items():
                    (Path(tmp) / f"{slugs[name]}.json").write_text(json.dumps(record))
                self.assertEqual(profile.main(), 1)  # The stub produced no new records.
                self.assertEqual(len(run.call_args.args[0]), expected)

    def test_a_failed_package_build_fails_only_the_units_that_need_it(self):
        error = profile.subprocess.CalledProcessError(1, "npm")
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()), \
             mock.patch.object(profile.subprocess, "run"), \
             mock.patch.object(profile.Runner, "prepare_package", side_effect=[error, error, None]) as package:
            unit = next(u for u in profile.full_units(ROOT) if u.kind == "js")
            runner = profile.Runner(ROOT, Path(tmp), "revision", "1/1", 1, time.monotonic() + 60)
            self.addCleanup(profile.shutil.rmtree, runner.work, True)
            runner.prepare([unit])
            self.assertEqual(package.call_count, 2)
            runner.attempt(unit, os.sched_getaffinity(0), True)
            record = profile.load_records(Path(tmp))[0][unit.id]
            self.assertEqual(record["status"], "failed")
            self.assertIn("package was not prepared", record["error"])
            runner.prepare([unit])
            self.assertEqual(runner.package_error, "")

    def test_an_absent_toolchain_opt_out_is_refused(self):
        with mock.patch.object(sys, "argv", ["zk_query_ci.py", "full", "--evidence", "/nonexistent"]), \
             mock.patch.dict(os.environ, {"SPARQ_ZK_ALLOW_MISSING_TOOLCHAIN": "1"}), self.assertRaises(ValueError):
            profile.main()


class QueryPolicyFeatures(unittest.TestCase):
    def policy_listing(self):
        return [f"sparq_noir_query_core ops_core_envelope::{name}" for name in profile.POLICY_CONTRACTS]

    def test_policy_inventory_keeps_the_consumer_guards(self):
        required = {
            "selected_policy_cannot_drop_requested_holder",
            "selected_policy_refuses_an_unknown_feature_tag",
            "selected_holder_refuses_an_unknown_feature_tag",
            "selected_status_cannot_accept_a_false_public_flag",
            "selected_validity_cannot_accept_a_false_public_flag",
            "selected_freshness_cannot_accept_a_false_public_flag",
            "selected_policy_cannot_hide_a_disabled_status_root",
            "selected_policy_cannot_hide_a_disabled_validity_time",
            "selected_policy_cannot_hide_a_disabled_freshness_time",
            "selected_holder_consumer_checks_a_required_signature",
            "disabled_holder_consumer_refuses_signature_evidence",
            "status_property_selection_refuses_an_unsigned_row",
            "status_property_selection_refuses_another_subject_with_the_same_value",
            "status_property_selection_refuses_another_predicate_with_the_same_value",
            "status_property_selection_refuses_a_named_graph",
        }
        self.assertLessEqual(required, set(profile.POLICY_CONTRACTS))

    def test_policy_listing_requires_every_flag_and_source_control(self):
        names = self.policy_listing()
        profile.check_policy_listing("\n".join(names))
        for missing in range(len(names)):
            with self.subTest(missing=missing), self.assertRaises(ValueError):
                profile.check_policy_listing("\n".join(names[:missing] + names[missing + 1:]))

    def test_hosted_filters_reach_the_policy_controls(self):
        for name in profile.POLICY_CONTRACTS:
            qualified = f"ops_core_envelope::{name}"
            self.assertTrue(any(selected in qualified for selected in profile.NOIR_FILTERS), qualified)

    def test_hosted_execution_checks_its_core_listing_before_running(self):
        from contextlib import redirect_stdout
        import io
        import os
        import subprocess
        from unittest import mock
        names = [f"sparq_noir_query_core {name}" for name in operator_cases()]
        names += ["sparq_noir_query_core ops_core_reads::reads_check_every_active_input_row"]
        names += [f"sparq_noir_query_core ops_core_scan_tests::{name}" for name in profile.INDEXED_SCAN_CONTRACTS]
        names += [f"sparq_noir_query_core {name}" for name in REPEATED_SCAN_TESTS + OPENING_AND_EXPRESSION_TESTS]
        names += self.policy_listing()
        core = ROOT / "zk/noir-query/core"
        for missing, other_package in (
            (None, False),
            ("ops_core_scan_tests::indexed_scan_rejects_a_constant_match_in_output_padding", True),
            ("ops_core_scan_tests::indexed_scan_rejects_a_wrong_payload_source", False),
            ("ops_closed_plan_tests::substitution_scan_rejects_the_later_position_payload", False),
            ("suite_metadata_tests::digest_opening_cannot_change_a_term_kind", False),
            ("expr_binding_tests::bind_error_is_unbound", False),
            ("expr_binding_tests::bind_error_is_unbound", True),
            ("ops_core_envelope::selected_holder_refuses_an_unknown_feature_tag", False),
            ("ops_core_envelope::selected_holder_refuses_an_unknown_feature_tag", True),
        ):
            missing_row = f"sparq_noir_query_core {missing}"
            listing = [name for name in names if name != missing_row]
            if other_package:
                listing.append(f"other_package {missing}")
            with self.subTest(missing=missing, other_package=other_package), \
                 redirect_stdout(io.StringIO()), \
                 mock.patch.object(sys, "argv", ["zk_query_ci.py", "hosted", "--root", str(ROOT)]), \
                 mock.patch.dict(os.environ, {"SPARQ_ZK_ALLOW_MISSING_TOOLCHAIN": "0"}), \
                 mock.patch.object(profile.os, "sched_setaffinity"), \
                 mock.patch.object(profile.subprocess, "run", return_value=subprocess.CompletedProcess(
                     [], 0, stdout="\n".join(listing))) as run:
                if missing is None:
                    self.assertEqual(profile.main(), 0)
                else:
                    with self.assertRaisesRegex(ValueError, "contract inventory is incomplete"):
                        profile.main()
                core_calls = [call for call in run.call_args_list
                              if call.kwargs["cwd"] == core and call.args[0][:2] == ["nargo", "test"]]
                self.assertEqual(len(core_calls), 2 if missing is None else 1)
                listing_call = core_calls[0]
                self.assertIn("--list-tests", listing_call.args[0])
                self.assertTrue(listing_call.kwargs["check"])
                if missing is None:
                    execution_call = core_calls[1]
                    self.assertEqual(listing_call.args[0], [*execution_call.args[0], "--list-tests"])
                    self.assertNotIn("--no-run", execution_call.args[0])
                    self.assertTrue(execution_call.kwargs["check"])
                else:
                    self.assertEqual(run.call_args, listing_call)


if __name__ == "__main__":
    unittest.main()
