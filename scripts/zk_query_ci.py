#!/usr/bin/env python3
"""Explicit hosted and dispatch profiles for the query toolchain lane.

`hosted` runs its commands in order. `full` divides the complete inventory into
work units, assigns every unit to one shard and writes one evidence record per
unit. `aggregate` accepts a full run only when the merged records cover the
inventory exactly: each unit once, each live case of a split test once, every
passing manifest case, every Noir core test and every host test.

    zk_query_ci.py full --shard 3/24 --evidence DIR [--only REGEX]
    zk_query_ci.py aggregate --evidence DIR [--only REGEX]

A run with `--only` is partial and its aggregate never reports a full result.

`representative` is the bounded part of the sweep that the runs after merges cover: both
compiler agreement drivers over one program per operator family. The selection
is computed from the generated programs (tests/support/representatives.rs). Its
units, records and summaries carry their own names, so they never complete a
full run, and its aggregate reports a subset.

    zk_query_ci.py representative --shard 1/3 --evidence DIR
    zk_query_ci.py aggregate --of representative --shards 3 --evidence DIR
"""
from __future__ import annotations

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

QUERY_PREFIX = "crates/sparq-zk-query/"
CORE = "zk/noir-query/core"
HOSTED_TESTS = (
    "tests/execution.rs::indexed_scan_hints_execute_in_each_witness_layout",
    "tests/execution.rs::repeated_scan_variable_keeps_the_first_position_payload",
    "tests/proofs.rs::native_proof_reconstructs_inputs_and_consumes_only_after_acceptance",
    "tests/proofs.rs::ecdsa_prepared_shape_and_signed_lexical_forms",
    "tests/proofs.rs::holder_keeps_interpreter_capacity_details_local",
    "tests/proofs.rs::minimum_row_bucket_retains_the_exact_native_key",
    "tests/authentication.rs::suite_program_checks_authentication_membership_keys_and_credential_limits",
    "tests/authentication.rs::suite_constant_scan_preserves_literal_identity",
    "tests/authentication.rs::read_site_keys_bind_complete_consumer_inputs_and_lexical_openings",
    "tests/property_paths.rs::authenticated_paths_use_the_reserved_issuer_graph_only_in_graph_scope",
    "tests/authentication.rs::canonical_envelope_executes_complete_private_evidence_and_policy_controls",
    "tests/authentication.rs::converted_credential_view_cannot_be_witnessed_or_constructed",
)
OPERATORS = ("scan", "join", "filter", "project", "distinct", "slice", "values", "ask", "select")
INDEXED_SCAN_CONTRACTS = (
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
)
REPEATED_SCAN_CONTRACTS = (
    "ops_core_scan_tests::repeated_scan_variable_retains_the_first_position_payload",
    "ops_core_scan_tests::repeated_scan_variable_rejects_the_later_position_payload",
    "ops_closed_plan_tests::default_scan_keeps_the_first_position_of_a_repeated_variable",
    "ops_closed_plan_tests::graph_scan_keeps_the_first_position_of_a_repeated_variable",
    "ops_closed_plan_tests::substitution_scan_keeps_the_first_position_payload",
    "ops_closed_plan_tests::substitution_scan_rejects_the_later_position_payload",
)
ROWS_CONTRACTS = (
    "scan_ground_ask_requires_a_live_empty_mapping",
    "identity_named_view_excludes_default_assertions_and_inactive_rows",
    "rows_plain_string_numeric_class_is_not_a_numeric_value",
    "rows_plain_string_range_class_still_compares_identity",
    "expression_string_ordering_keeps_checked_payloads",
    "rows_plain_string_identity_ignores_unused_key_classes",
    "rows_join_excludes_inactive_source_pairs",
    "rows_join_preserves_bag_multiplicity",
    "rows_join_cannot_reuse_an_output_occurrence",
    "rows_join_cannot_emit_a_pair_twice",
    "rows_join_preserves_duplicate_payload_order",
    "rows_join_refuses_swapped_duplicate_payloads",
    "rows_join_shared_bindings_keep_the_left_payload",
    "rows_join_unbound_compatibility_retains_the_bound_cell",
    "rows_join_skips_an_incompatible_pair_before_a_match",
    "rows_join_incompatible_pairs_cannot_contribute",
    "rows_join_authenticates_the_output_identity",
    "rows_join_authenticates_the_key_class",
    "rows_join_authenticates_the_key",
    "rows_join_authenticates_the_datatype",
    "rows_join_authenticates_the_language",
    "rows_join_covers_a_full_left_input_bucket",
    "rows_permutation_refuses_output_capacity",
    "rows_ordered_projection_refuses_output_capacity",
    "rows_ordered_projection_preserves_duplicate_payload_order",
    "rows_ordered_projection_refuses_swapped_payloads",
    "rows_ordered_projection_refuses_a_changed_identity",
    "rows_ordered_projection_requires_canonical_order",
    "rows_ordered_projection_checks_input_padding",
    "rows_ordered_projection_refuses_missing_rows",
    "rows_ordered_projection_refuses_extra_rows",
    "rows_filter_preserves_selected_duplicate_payloads",
    "rows_filter_refuses_a_different_duplicate_payload",
    "rows_filter_preserves_a_full_input_with_a_smaller_output_bucket",
    "rows_filter_authenticates_the_key_class",
    "rows_filter_authenticates_the_key",
    "rows_filter_authenticates_the_datatype",
    "rows_filter_authenticates_the_language",
    "rows_filter_authenticates_the_identity",
    "rows_filter_authenticates_the_kind",
    "rows_filter_authenticates_the_scope",
    "rows_filter_authenticates_the_bound_flag",
    "rows_filter_checks_input_padding",
    "rows_projection_preserves_stable_duplicate_payloads",
    "rows_projection_refuses_swapped_duplicate_payloads",
    "rows_projection_sorts_the_complete_bucket",
    "rows_permutation_preserves_multiplicity",
    "rows_permutation_refuses_missing_rows",
    "rows_permutation_refuses_extra_rows",
    "rows_permutation_checks_output_order",
    "rows_permutation_checks_input_padding",
    "rows_permutation_checks_output_padding",
    "rows_scan_keeps_the_first_duplicate_payload",
    "rows_scan_authenticates_the_key_class",
    "rows_scan_authenticates_the_key",
    "rows_scan_authenticates_the_datatype",
    "rows_scan_authenticates_the_language",
    "rows_scan_refuses_duplicate_output_bindings",
    "rows_scan_cannot_truncate_a_full_bucket",
    "rows_temporal_scalar_matches_the_existing_byte_extraction",
    "rows_temporal_scalar_refuses_nonzero_tail",
    "rows_temporal_scalar_refuses_a_different_header",
    "rows_temporal_scalar_refuses_an_overflowing_word",
)
POLICY_CONTRACTS = (
    'selected_policy_retains_zero_disabled_words',
    'selected_policy_cannot_drop_requested_holder',
    'selected_policy_cannot_drop_requested_status',
    'selected_policy_cannot_drop_requested_validity',
    'selected_policy_cannot_drop_requested_freshness',
    'selected_policy_cannot_enable_an_unrequested_check',
    'selected_policy_cannot_hide_a_disabled_status_root',
    'selected_policy_cannot_hide_a_disabled_validity_time',
    'selected_policy_cannot_hide_a_disabled_freshness_time',
    'selected_policy_all_consumers_remain_required',
    'disabled_holder_consumer_refuses_signature_evidence',
    'selected_status_cannot_accept_a_false_public_flag',
    'selected_holder_consumer_checks_a_required_signature',
    'selected_validity_cannot_accept_a_false_public_flag',
    'selected_freshness_cannot_accept_a_false_public_flag',
    'status_property_selection_returns_the_authenticated_object',
    'status_property_selection_refuses_another_subject_with_the_same_value',
    'status_property_selection_refuses_another_predicate_with_the_same_value',
    'status_property_selection_refuses_a_named_graph',
    'status_property_selection_refuses_an_unsigned_row',
    'selected_policy_refuses_an_unknown_feature_tag',
    'selected_holder_refuses_an_unknown_feature_tag',
)
OPENING_AND_EXPRESSION_CONTRACTS = (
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

def operator_contract(name: str) -> str:
    module = "ops_closed_join" if name.startswith(("join_", "rows_join_")) else "ops_core_tests"
    return f"{module}::{name}"


NOIR_FILTERS = tuple(operator_contract(f"{op}_") for op in OPERATORS) + (
    "ops_closed_join::rows_join_", "ops_closed_join::values_unbound_", "ops_closed_join::blank_scope_",
    "ops_core_scan_tests::indexed_scan_",
    "ops_path_tests::", "ops_core_list_tests::", "ops_key_number_tests::",
    "ops_core_tests::rows_", "ops_core_reads::", "ops_core_suite::table_identity_", "ops_core_tests::identity_",
    "ops_core_tests::expression_temporal_key_",
    "ops_core_tests::expression_same_type_strings_compare_authenticated_identity",
    "ops_core_tests::expression_string_ordering_keeps_checked_payloads",
    "ops_core_envelope::", "ops_pattern::", "ops_concat::", "ops_closed_group_plan::",
) + REPEATED_SCAN_CONTRACTS + OPENING_AND_EXPRESSION_CONTRACTS


def live_tests(root: Path) -> set[str]:
    result = set()
    for raw in (root / QUERY_PREFIX / "tests/live-tests.txt").read_text().splitlines():
        line = raw.split("#", 1)[0].strip()
        if not line:
            continue
        kind, ident = line.split()
        if kind not in {"live", "structural"} or not re.fullmatch(r"(?:tests|src)/[\w/]+\.rs::\w+", ident):
            raise ValueError(f"invalid live inventory row: {line}")
        if kind == "live":
            if ident in result:
                raise ValueError(f"duplicate live test: {ident}")
            result.add(ident)
    if not set(HOSTED_TESTS) <= result:
        raise ValueError("hosted tests must be in the live inventory")
    return result


def common_steps(root: Path) -> list[tuple[list[str], Path]]:
    core = root / CORE
    smoke = root / "zk/noir-query/fixtures/generated_smoke"
    return [
        (["python3", "bench/zk-paper/assurance/run.py", "checks", "--wiring"], root),
        (["node", "zk/noir-query/compiler-agreement/check.mjs", "--self-test"], root),
        (["nargo", "check"], core),
        (["python3", "scripts/check-noir-dependency-aliases.py"], root),
        (["nargo", "check"], smoke),
        (["nargo", "test", "--test-threads", "1"], smoke),
    ]


def steps(root: Path, profile: str) -> list[tuple[list[str], Path]]:
    live = live_tests(root)
    if profile != "hosted":
        raise ValueError("query execution profile")
    core = root / CORE
    result = common_steps(root) + [
        (["nargo", "test", "--test-threads", "4", *NOIR_FILTERS], core),
        (["cargo", "check", "-p", "sparq-zk-query", "--target", "wasm32-unknown-unknown"], root),
        (["cargo", "check", "-p", "sparq-zk-query", "--target", "wasm32-unknown-unknown", "--features", "ordered-json"], root),
    ]
    skips = [arg for ident in sorted(live) for arg in ("--skip", ident.rsplit("::", 1)[1])]
    for features in ([], ["--features", "ordered-json"]):
        result.append((["cargo", "test", "-p", "sparq-zk-query", *features, "--", "--test-threads=1", *skips], root))
    for ident in HOSTED_TESTS:
        source, test = ident.split("::")
        if not re.fullmatch(r"tests/\w+\.rs", source):
            raise ValueError("hosted integration test target")
        result.append((["cargo", "test", "-p", "sparq-zk-query", "--test", Path(source).stem,
                        test, "--", "--include-ignored", "--exact", "--test-threads=1"], root))
    return result


def single_cpu(command: list[str]) -> bool:
    """A hosted live test, which runs pinned to one CPU beside the others."""
    return "--exact" in command


def run_pinned(commands: list[tuple[list[str], Path]], env: dict[str, str], root: Path) -> None:
    """Run every command on one CPU, as many at once as there are CPUs."""
    cpus = queue.SimpleQueue()
    for cpu in (available := os.sched_getaffinity(0)):
        cpus.put(cpu)

    def run(step: tuple[list[str], Path]) -> subprocess.CompletedProcess:
        command, cwd = step
        name = " ".join(("Running", str(cwd.relative_to(root)), *command))
        # One write per message, so lines from other workers cannot split it.
        print(name + "\n", end="", flush=True)
        done = subprocess.run(command, cwd=cwd, env=env, text=True,
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        print(f"Output of {name}\n{done.stdout}\n", end="", flush=True)
        return done

    # On Linux the affinity belongs to the worker thread, and its children inherit it.
    with ThreadPoolExecutor(len(available), initializer=lambda: os.sched_setaffinity(0, {cpus.get()})) as pool:
        results = list(pool.map(run, commands))
    for done in results:
        done.check_returncode()


def listed_core_tests(output: str) -> set[str]:
    names = set()
    for line in output.splitlines():
        words = line.split()
        if len(words) == 2 and words[0] == "sparq_noir_query_core":
            names.add(words[1])
    return names


def check_noir_listing(output: str) -> int:
    names = listed_core_tests(output)
    required = {operator_contract(f"{op}_{case}") for op in OPERATORS
                for case in ("honest", "missing", "extra", "reordered", "padding", "overflow")}
    required |= {operator_contract(name) for name in ROWS_CONTRACTS}
    required |= {f"ops_core_scan_tests::{name}" for name in INDEXED_SCAN_CONTRACTS}
    required.update(REPEATED_SCAN_CONTRACTS + OPENING_AND_EXPRESSION_CONTRACTS)
    if not required <= names or not any(n.startswith("ops_core_reads::") for n in names):
        raise ValueError("hosted Noir contract inventory is incomplete")
    return len(names)


def check_policy_listing(output: str) -> None:
    names = listed_core_tests(output)
    required = {f"ops_core_envelope::{name}" for name in POLICY_CONTRACTS}
    if not required <= names:
        raise ValueError("hosted policy contract inventory is incomplete")


# --------------------------------------------------------------------------- #
# The sharded full profile
# --------------------------------------------------------------------------- #

# The workflow matrix must list exactly these shards.
FULL_SHARDS = 24
NOIR_PARTS = 12
# A worst-case corpus case takes about ten minutes on a hosted runner, so these
# sizes keep one unit within about an hour.
CASES_PER_PART = 6
PROGRAMS_PER_PART = 5
AGREEMENT = "tests/coverage.rs::compiler_agreement_for_every_passing_plan"
CORPUS = "tests/coverage.rs::"
# Case counts, when last recorded, of the coverage.rs tests that select their cases
# through `support/case_part.rs`. A count only sizes the split: `families` finds the
# tests in the source, the recorded scope decides completeness, an unlisted test
# runs as one unit, and a stale count prints a note.
FAMILY_SIZES = {CORPUS + name: count for name, count in (
    ("corpus_cases_execute_with_engine_expected_result_and_altered_witness_controls", 139),
    ("property_path_corpus_executes_with_altered_witness_controls", 36),
    ("construct_corpus_executes_with_altered_witness_controls", 12),
    ("order_lane_local_structural_controls", 24), ("order_lane_term_controls", 12),
    ("order_lane_structural_controls", 12), ("order_lane_group_operand_controls", 12),
    ("order_lane_concat_controls", 12), ("order_lane_reduction_controls", 13),
    ("order_lane_numeric_controls", 11), ("order_lane_sequence_controls", 9),
    ("order_lane_join_controls", 4), ("order_lane_fixed_chain_controls", 3),
    ("expression_corpus_promoted", 30), ("expression_corpus_constants", 2),
    ("expression_corpus_conditions", 5), ("expression_corpus_signed", 1),
    ("expression_corpus_merged", 1), ("expression_corpus_arithmetic", 8),
    ("expression_corpus_grouping", 3), ("expression_corpus_temporal", 2),
    ("expression_corpus_casts", 2), ("expression_corpus_strings", 3),
    ("expression_corpus_search", 2),
    *((f"expression_corpus_private_{name}", count) for name, count in (
        ("groups", 15), ("wide", 9), ("scalars", 9), ("order", 9), ("instants", 9),
        ("predicates", 8), ("branches", 7), ("totals", 6), ("exacteq", 6), ("truth", 5),
        ("slots", 5), ("numeric", 5), ("guards", 5), ("edges", 5), ("tally", 4),
        ("outer", 4), ("origins", 4), ("lex", 4), ("correlated", 4), ("compare", 4),
        ("beyond", 4), ("strings", 3), ("pairs", 3), ("members", 3), ("math", 3),
        ("limits", 3), ("iri", 3), ("choice", 3), ("casts", 3), ("absent", 3),
        ("stamp", 2), ("signedlist", 2), ("search", 2), ("pattern", 2), ("calendar", 2),
        ("buckets", 2), ("widths", 1), ("text", 1), ("optional", 1), ("hashes", 1),
        ("case", 1), ("branches_capture", 1))),
)}
PROGRAMS = 386
# The bounded selection. Its size, like the counts above, only sizes the split.
REPRESENTATIVE = "representative"
REPRESENTATIVE_SHARDS = 3
REPRESENTATIVE_PROGRAMS = 39
REPRESENTATIVE_PER_PART = 3
# Minutes for one unit and for one shard, within the job's own limit.
REPRESENTATIVE_LIMITS = "--unit-timeout 40 --deadline 75"
# Relative sizes of single tests that execute several large programs.
LONG_TESTS = ("six_solid_targets", "seeded_", "corpus", "proof_profile", "pq_", "generated_")
JS_SETUP_WEIGHT = 20
CASE_ENV = ("SPARQ_QUERY_CASE_PART", "SPARQ_QUERY_CASE_EVIDENCE")


@dataclass(frozen=True)
class Unit:
    """One independently executed and recorded piece of the full inventory."""
    id: str
    kind: str
    weight: int
    ident: str = ""
    part: tuple[int, int] = (1, 1)
    features: str = ""
    selection: str = ""

    @property
    def case_part(self) -> str:
        """The value of SPARQ_QUERY_CASE_PART, which the case evidence repeats."""
        return (self.selection and self.selection + ":") + f"{self.part[0]}/{self.part[1]}"

    @property
    def slug(self) -> str:
        digest = hashlib.sha256(self.id.encode()).hexdigest()[:8]
        return re.sub(r"[^A-Za-z0-9]+", "_", self.id)[:100] + "_" + digest


def families(root: Path) -> dict[str, int]:
    """The split corpus tests, found by their calls in coverage.rs."""
    text = (root / QUERY_PREFIX / "tests/coverage.rs").read_text()
    bodies = re.split(r"^fn (?=\w+\()", text, flags=re.M)[1:]
    names = [CORPUS + body.split("(", 1)[0] for body in bodies
             if re.search(r"\bexecute_(?:corpus_cases|expression_family)\(", body.split("\n", 1)[1])]
    names = [name for name in names if name != CORPUS + "execute_expression_family"]
    return {name: FAMILY_SIZES.get(name, CASES_PER_PART) for name in names}


def default_run(root: Path, ident: str) -> bool:
    """Whether a live test carries no `#[ignore]`, so a plain test run includes it."""
    source, name = ident.split("::")
    text = (root / QUERY_PREFIX / source).read_text()
    heads = [m.start() for m in re.finditer(rf"^[ \t]*fn {name}\(", text, re.M)]
    if len(heads) != 1:
        raise ValueError(f"live test definition: {ident}")
    attributes = []
    for line in reversed(text[:heads[0]].splitlines()):
        if not line.lstrip().startswith(("#[", "//")):
            break
        attributes.append(line.strip())
    if "#[test]" not in attributes:
        raise ValueError(f"live test attribute: {ident}")
    return not any(a.startswith("#[ignore") for a in attributes)


def split(name: str, kind: str, parts: int, weight: int, ident: str = "", total: int = 0,
          selection: str = "") -> list[Unit]:
    width = len(str(parts))
    return [Unit(f"{name}#{i:0{width}}/{parts}", kind,
                 weight * len(range(i - 1, total, parts)) if total else weight, ident, (i, parts),
                 selection=selection)
            for i in range(1, parts + 1)]


def full_units(root: Path) -> list[Unit]:
    """The complete inventory of the full profile, in a fixed order."""
    live = live_tests(root)
    sizes = families(root)
    if not sizes or not set(sizes) | {AGREEMENT} <= live:
        raise ValueError("a split live test left the live inventory")
    units = [Unit("common", "common", 10), Unit("host:default", "host", 10),
             Unit("host:ordered-json", "host", 10, features="ordered-json")]
    units += split("noir-core", "noir", NOIR_PARTS, 8)
    for ident in sorted(live):
        if ident in sizes or ident == AGREEMENT:
            total, size, weight = ((PROGRAMS, PROGRAMS_PER_PART, 6) if ident == AGREEMENT
                                   else (sizes[ident], CASES_PER_PART, 6))
            units += split("live:" + ident, "cases", -(-total // size), weight, ident, total)
            continue
        weight = 45 if any(word in ident for word in LONG_TESTS) else 15
        units.append(Unit("live:" + ident, "live", weight, ident))
        if default_run(root, ident):
            units.append(Unit("live-ordered:" + ident, "live", weight, ident, features="ordered-json"))
    units += split("js-agreement", "js", -(-PROGRAMS // PROGRAMS_PER_PART), 6, total=PROGRAMS)
    if len({u.id for u in units}) != len(units) or len({u.slug for u in units}) != len(units):
        raise ValueError("full work unit identities must be distinct")
    return units


def representative_units(root: Path) -> list[Unit]:
    """Both agreement drivers over the bounded program selection."""
    if AGREEMENT not in live_tests(root):
        raise ValueError("the compiler agreement test left the live inventory")
    total, parts = REPRESENTATIVE_PROGRAMS, -(-REPRESENTATIVE_PROGRAMS // REPRESENTATIVE_PER_PART)
    # The JavaScript driver is the slower of the two, and each part also starts its own inventory.
    drivers = (("live:" + AGREEMENT, "cases", 6, AGREEMENT), ("js-agreement", "js", 12, ""))
    return [unit for name, kind, weight, ident in drivers
            for unit in split(f"{REPRESENTATIVE}-{name}", kind, parts, weight, ident, total, REPRESENTATIVE)]


def partition(units: list[Unit], shards: int) -> list[list[Unit]]:
    """Assign every unit to one shard: longest first, to the least loaded shard.

    JavaScript units need a package build, so only half of the shards take them.
    """
    if shards < 1:
        raise ValueError("shard count")
    load = [0] * shards
    result: list[list[Unit]] = [[] for _ in range(shards)]
    for unit in sorted(units, key=lambda u: (u.kind != "js", -u.weight, u.id)):
        allowed = range((shards + 1) // 2 if unit.kind == "js" else shards)
        target = min(allowed, key=lambda i: (load[i], i))
        load[target] += unit.weight + (JS_SETUP_WEIGHT if unit.kind == "js" and not result[target] else 0)
        result[target].append(unit)
    return [sorted(shard, key=lambda u: (-u.weight, u.id)) for shard in result]


def parse_shard(text: str) -> tuple[int, int]:
    match = re.fullmatch(r"([1-9]\d*)/([1-9]\d*)", text)
    if not match or int(match[1]) > int(match[2]):
        raise ValueError(f"shard must be i/N with 1 <= i <= N, got {text!r}")
    return int(match[1]), int(match[2])


def selected_units(root: Path, shard: str | None = None, only: str | None = None,
                   profile: str = "full") -> list[Unit]:
    if profile not in {"full", REPRESENTATIVE}:
        raise ValueError("work unit profile")
    if profile == REPRESENTATIVE and only:
        raise ValueError("the representative selection cannot be narrowed")
    units = full_units(root) if profile == "full" else representative_units(root)
    if only:
        units = [u for u in units if re.search(only, u.id)]
        if not units:
            raise ValueError(f"no work unit matches {only!r}")
    if shard is None:
        return units
    index, shards = parse_shard(shard)
    return partition(units, shards)[index - 1]


def passing_cases(root: Path) -> set[str]:
    """Passing manifest cases, read independently of the Rust and JavaScript merges."""
    status = {c["id"]: c["status"] for c in json.loads((root / "zk/noir-query/coverage.json").read_text())["cases"]}
    for path in sorted((root / "zk/noir-query/coverage.d").glob("*.json")):
        status.update((c["id"], c["status"]) for c in json.loads(path.read_text()).get("cases", []))
    return {name for name, value in status.items() if value == "passing"}


def noir_test_names(source: str) -> list[str]:
    text = re.sub(r"//[^\n]*", "", source)
    return re.findall(r"#\[test\b[^\n]*\]\s*(?:#\[[^\n]*\]\s*)*(?:unconstrained\s+)?fn\s+(\w+)", text)


def source_noir_tests(root: Path) -> Counter:
    """Names of the core's Noir tests by a source scan, to check `--list-tests`."""
    return Counter(name for path in (root / CORE / "src").rglob("*.nr") for name in noir_test_names(path.read_text()))


def noir_part(name: str, parts: int) -> int:
    return int.from_bytes(hashlib.sha256(name.encode()).digest()[:8], "big") % parts + 1


# Records ------------------------------------------------------------------- #


def read_cases(text: str) -> dict:
    """The case evidence of one selection: its part, complete scope and passed cases."""
    rows = [line.split(" ") for line in text.splitlines()]
    if not rows or any(len(row) != 2 for row in rows) or rows[0][0] != "part":
        raise ValueError("case evidence is malformed")
    kinds = {"scope": [], "passed": []}
    for kind, value in rows[1:]:
        if kind not in kinds:
            raise ValueError("case evidence is malformed")
        kinds[kind].append(value)
    return {"part": rows[0][1], **kinds}


def check_record(unit: Unit, record: dict) -> None:
    """Raise unless a record proves that its unit ran and passed completely."""
    if record.get("unit") != unit.id or record.get("status") != "passed":
        raise ValueError(f"status is {record.get('status')!r}")
    if unit.kind in {"cases", "js"}:
        cases = record["cases"]
        scope, passed = cases["scope"], cases["passed"]
        index, parts = unit.part
        if cases["part"] != unit.case_part or len(set(scope)) != len(scope):
            raise ValueError("case evidence belongs to another selection")
        if not passed or sorted(passed) != sorted(scope[index - 1::parts]):
            raise ValueError("case evidence is incomplete")
    if unit.kind in {"live", "cases"}:
        entered = {line[6:] for line in record["ledger"] if line.startswith("enter ")}
        completed = {line[9:] for line in record["ledger"] if line.startswith("complete ")}
        source = QUERY_PREFIX + unit.ident.split("::")[0]
        if len(entered) != 1 or entered != completed or len(record["ledger"]) != 2 \
                or next(iter(entered)).rsplit(":", 1)[0] != source:
            raise ValueError("the live test left no single entry and completion")
    elif unit.kind == "noir":
        listing = record["listing"]
        expected = sorted(n for n in listing if noir_part(n, unit.part[1]) == unit.part[0])
        if not listing or len(set(listing)) != len(listing) or sorted(record["passed"]) != expected:
            raise ValueError("Noir core tests are missing from the evidence")
    elif unit.kind == "host":
        if not record["targets"]:
            raise ValueError("no host test target ran")
        for target, tests in record["targets"].items():
            if sorted(tests["passed"] + tests["live"]) != sorted(tests["listed"]) or set(tests["passed"]) & set(tests["live"]):
                raise ValueError(f"host tests are missing from the evidence: {target}")


def load_records(directory: Path) -> tuple[dict[str, dict], list[str]]:
    records: dict[str, dict] = {}
    problems = []
    for path in sorted(directory.rglob("*.json")):
        try:
            record = json.loads(path.read_text())
            name = record["unit"]
        except (ValueError, KeyError, TypeError):
            problems.append(f"{path.name}: unreadable record")
            continue
        if name in records:
            problems.append(f"{name}: recorded more than once")
        records[name] = record
    return records, problems


def revision(root: Path) -> str:
    return subprocess.run(["git", "rev-parse", "HEAD"], cwd=root, text=True, capture_output=True, check=True).stdout.strip()


def modified(root: Path) -> bool:
    return bool(subprocess.run(["git", "status", "--porcelain", "--untracked-files=no"], cwd=root, text=True, capture_output=True, check=True).stdout)


def check_evidence(root: Path, directory: Path, commit: str, shard: str | None = None,
                   only: str | None = None, profile: str = "full") -> tuple[list[str], dict[str, dict]]:
    """Every reason the records do not prove the selection, and the records.

    Without a shard or a filter this is the complete inventory of the profile, and
    the records must additionally agree with each other and with the sources.
    """
    units = selected_units(root, shard, only, profile)
    records, problems = load_records(directory)
    problems += [f"{name}: not a selected work unit" for name in sorted(set(records) - {u.id for u in units})]
    valid: dict[str, dict] = {}
    for unit in units:
        record = records.get(unit.id)
        if record is None:
            problems.append(f"{unit.id}: no record")
            continue
        try:
            if record.get("commit") != commit:
                raise ValueError("recorded for another revision")
            check_record(unit, record)
            valid[unit.id] = record
        except (ValueError, KeyError, TypeError, AttributeError) as error:
            problems.append(f"{unit.id}: {error}")
    if shard is None and not only and not problems:
        check = check_inventory if profile == "full" else check_representative
        problems += check(root, units, valid)
    return problems, records


def check_parts(units: list[Unit], records: dict[str, dict], sizes: dict[str, int],
                ) -> tuple[list[str], dict[str, list[str]]]:
    """The union of the passed cases of each split test, and the parts that do not add up."""
    problems = []
    groups: dict[str, list[Unit]] = {}
    for unit in units:
        if unit.kind in {"cases", "js"}:
            groups.setdefault(unit.ident or unit.kind, []).append(unit)
    union: dict[str, list[str]] = {}
    for name, parts in groups.items():
        scopes = {tuple(records[u.id]["cases"]["scope"]) for u in parts}
        union[name] = [case for u in parts for case in records[u.id]["cases"]["passed"]]
        if len(scopes) != 1 or sorted(union[name]) != sorted(next(iter(scopes))):
            problems.append(f"{name}: the parts do not add up to one scope")
        if len(union[name]) != sizes.get(name):
            print(f"note: {name} has {len(union[name])} items; its recorded size is {sizes.get(name)}")
    return problems, union


def program_cases(items: list[str]) -> list[str]:
    return [case for item in items for case in item.split("=", 1)[1].split(",")]


def check_representative(root: Path, units: list[Unit], records: dict[str, dict]) -> list[str]:
    sizes = {AGREEMENT: REPRESENTATIVE_PROGRAMS, "js": REPRESENTATIVE_PROGRAMS}
    problems, union = check_parts(units, records, sizes)
    if set(union) != set(sizes):
        return [*problems, "case evidence is missing for an agreement driver"]
    if sorted(union[AGREEMENT]) != sorted(union["js"]):
        problems.append("the native and JavaScript agreement programs differ")
    cases = program_cases(union[AGREEMENT])
    if not cases or len(cases) != len(set(cases)) or not set(cases) <= passing_cases(root):
        problems.append("the representative programs are not distinct passing cases")
    return problems


def check_inventory(root: Path, units: list[Unit], records: dict[str, dict]) -> list[str]:
    sizes = families(root)
    problems, union = check_parts(units, records, {**sizes, AGREEMENT: PROGRAMS, "js": PROGRAMS})
    if set(union) != set(sizes) | {AGREEMENT, "js"}:
        problems.append("case evidence is missing for a split test")
        return problems
    passing = passing_cases(root)
    executed = {case for name in sizes for case in union[name]}
    if not passing or not passing <= executed:
        problems.append(f"passing cases without execution evidence: {sorted(passing - executed)}")
    for name in (AGREEMENT, "js"):
        cases = program_cases(union[name])
        if len(cases) != len(set(cases)) or set(cases) != passing:
            problems.append(f"{name}: compiler agreement does not cover the passing cases")
    if sorted(union[AGREEMENT]) != sorted(union["js"]):
        problems.append("the native and JavaScript agreement programs differ")
    noir = [records[u.id] for u in units if u.kind == "noir"]
    listing = noir[0]["listing"]
    if any(r["listing"] != listing for r in noir) or sorted(n for r in noir for n in r["passed"]) != sorted(listing):
        problems.append("the Noir core parts do not add up to one listing")
    if Counter(n.rsplit("::", 1)[-1] for n in listing) != source_noir_tests(root):
        problems.append("the Noir core listing differs from the sources")
    try:
        text = "\n".join(f"sparq_noir_query_core {n}" for n in listing)
        check_noir_listing(text)
        check_policy_listing(text)
    except ValueError as error:
        problems.append(str(error))
    live = live_tests(root)
    if set(records["host:default"]["live"]) != live:
        problems.append("the host run deferred something other than the live inventory")
    if set(records["host:ordered-json"]["live"]) != {i for i in live if default_run(root, i)}:
        problems.append("the ordered-json run deferred something other than its live tests")
    return problems


# Execution ----------------------------------------------------------------- #


def test_binaries(root: Path, features: str) -> dict[str, Path]:
    """Build the crate's tests; map each crate-relative source to its executable."""
    command = ["cargo", "test", "--locked", "-p", "sparq-zk-query", "--no-run", "--message-format=json"]
    if features:
        command += ["--features", features]
    print("Building", *command, flush=True)
    output = subprocess.run(command, cwd=root, text=True, stdout=subprocess.PIPE, check=True).stdout
    result = {}
    package = (root / QUERY_PREFIX).resolve()
    for line in output.splitlines():
        message = json.loads(line) if line.startswith("{") else {}
        if message.get("reason") == "compiler-artifact" and message.get("executable") and message["profile"]["test"]:
            source = Path(message["target"]["src_path"]).resolve()
            if source.is_relative_to(package):
                result[source.relative_to(package).as_posix()] = Path(message["executable"])
    if "src/lib.rs" not in result:
        raise ValueError("cargo reported no query test executables")
    return result


def available_memory() -> int:
    """Available memory in KiB."""
    return int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1])


class Runner:
    """Runs the units of one shard, a few at a time, each on its own processor.

    A failed or timed out unit does not stop the others. When memory runs low the
    newest unit is stopped and repeated alone, and no further unit starts beside a
    large one, so units can overlap without a memory estimate for each of them.
    """
    LOW_MEMORY_KIB = 1_500_000
    START_MEMORY_KIB = 5_000_000

    def __init__(self, root: Path, evidence: Path, commit: str, shard: str, timeout: int, deadline: float):
        self.root, self.evidence, self.commit, self.shard = root, evidence, commit, shard
        self.timeout, self.deadline = timeout, deadline
        self.binaries: dict[str, dict[str, Path]] = {}
        self.package_error = ""
        self.lock = threading.Lock()
        self.running: dict[str, dict] = {}
        self.active = 0
        # Outside the published records: a killed job leaves its workspaces behind.
        self.work = Path(tempfile.mkdtemp(prefix="sparq-query-units-"))
        env = os.environ.copy()
        for name in (*CASE_ENV, "SPARQ_NOIR_QUERY_SEED", "SPARQ_NOIR_QUERY_EVIDENCE",
                     "SPARQ_QUERY_AGREEMENT_CACHE", "SPARQ_ZK_LIVE_LEDGER"):
            env.pop(name, None)
        env["RAYON_NUM_THREADS"] = "1"
        env["SPARQ_NOIR_QUERY_PROOF_PROFILE"] = "full"
        self.env = env

    def prepare(self, units: list[Unit]) -> None:
        kinds = {u.kind for u in units}
        # Fetch the Noir dependencies once before units compile in parallel.
        for directory in (CORE, "zk/noir-query/fixtures/generated_smoke"):
            subprocess.run(["nargo", "check"], cwd=self.root / directory, check=True)
        for features in sorted({u.features for u in units if u.kind in {"live", "cases", "host"}}):
            self.binaries[features] = test_binaries(self.root, features)
        if "js" in kinds:
            # A failed package build or download must not cost the shard its other units.
            for attempt in (1, 2):
                try:
                    self.prepare_package()
                    self.package_error = ""
                    break
                except subprocess.CalledProcessError as error:
                    self.package_error = f"the package was not prepared: {error}"
                    print(f"Package preparation attempt {attempt} failed: {error}", flush=True)

    def prepare_package(self) -> None:
        lock = (self.root / "Cargo.lock").read_text()
        version = re.search(r'name = "wasm-bindgen"\nversion = "([^"]+)"', lock)[1]
        tool = shutil.which("wasm-bindgen")
        if not tool or version not in subprocess.run([tool, "--version"], text=True, capture_output=True).stdout.split():
            subprocess.run(["cargo", "install", "wasm-bindgen-cli", "--version", f"={version}", "--locked"],
                           cwd=self.root, check=True)
        subprocess.run(["npm", "ci", "--prefix", "js/zk-query", "--ignore-scripts"], cwd=self.root, check=True)
        subprocess.run(["node", "js/zk-query/scripts/build.mjs"], cwd=self.root, check=True)
        subprocess.run(["node", "js/zk-query/scripts/sources.mjs"], cwd=self.root, check=True)
        subprocess.run(["cargo", "build", "--locked", "-p", "sparq-zk-query", "--example", "compiler_fixtures"],
                       cwd=self.root, check=True)

    def list_tests(self, binary: Path, *flags: str) -> list[str]:
        output = subprocess.run([binary, "--list", *flags], text=True, capture_output=True, check=True).stdout
        return [line[:-6] for line in output.splitlines() if line.endswith(": test")]

    def live_name(self, ident: str, features: str) -> tuple[str, str]:
        """The cargo target and the exact libtest name of a live test."""
        source, name = ident.split("::")
        target = source if source.startswith("tests/") else "src/lib.rs"
        listed = self.list_tests(self.binaries[features][target])
        matches = [test for test in listed if test.rsplit("::", 1)[-1] == name]
        if len(matches) != 1:
            raise ValueError(f"{ident} matches {len(matches)} tests")
        return target, matches[0]

    def execute(self, job: dict, command: list, cwd: Path, extra: dict | None = None) -> str:
        """Run one command in its own process group and return its output."""
        offset = job["log"].stat().st_size if job["log"].exists() else 0
        with job["log"].open("a") as log:
            print("Running", *command, file=log, flush=True)
            with self.lock:
                if job["stop"]:
                    raise ValueError(job["stop"])
                process = subprocess.Popen([str(c) for c in command], cwd=cwd, env={**job["env"], **(extra or {})},
                                           stdout=log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
                                           start_new_session=True)
                job["process"] = process
            code = process.wait()
            # Children outlive a stopped test unless their group is stopped too.
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except (ProcessLookupError, PermissionError):
                pass
        if job["stop"]:
            raise ValueError(job["stop"])
        with job["log"].open(errors="replace") as log:
            log.seek(offset)
            output = log.read()
        if code:
            raise ValueError(f"exit status {code}")
        return output

    def run_unit(self, unit: Unit, job: dict) -> dict:
        root, core = self.root, self.root / CORE
        package = root / QUERY_PREFIX
        index, parts = unit.part
        result: dict = {}
        cases = job["tmp"] / "cases.txt"
        selection = {CASE_ENV[0]: unit.case_part, CASE_ENV[1]: str(cases)}
        if unit.kind == "common":
            for command, cwd in common_steps(root):
                self.execute(job, command, cwd)
        elif unit.kind == "noir":
            listing = subprocess.run(["nargo", "test", "--list-tests"], cwd=core, env=job["env"], text=True,
                                     capture_output=True, check=True).stdout
            names = sorted(listed_core_tests(listing))
            chosen = [n for n in names if noir_part(n, parts) == index]
            output = self.execute(job, ["nargo", "test", "--test-threads", "1", "--format", "json", "--exact", *chosen], core)
            events = [json.loads(line) for line in output.splitlines() if line.startswith("{")]
            result = {"listing": names,
                      "passed": [e["name"] for e in events if e.get("type") == "test" and e.get("event") == "ok"]}
        elif unit.kind == "js":
            if self.package_error:
                raise ValueError(self.package_error)
            self.execute(job, ["node", "js/zk-query/scripts/compiler-agreement-part.mjs", job["tmp"] / "agreement"],
                         root, {**selection, "SPARQ_NARGO": shutil.which("nargo"), "SPARQ_BB": shutil.which("bb")})
            result = {"cases": read_cases(cases.read_text())}
        elif unit.kind == "host":
            result = {"targets": {}, "live": []}
            live = {i for i in live_tests(root) if not unit.features or default_run(root, i)}
            deferred: dict[str, dict[str, str]] = {}
            for ident in sorted(live):
                target, name = self.live_name(ident, unit.features)
                deferred.setdefault(target, {})[name] = ident
            for target, binary in sorted(self.binaries[unit.features].items()):
                # The default run includes ignored tests; ordered-json never did.
                listed = self.list_tests(binary)
                ignored = set(self.list_tests(binary, "--ignored"))
                if unit.features:
                    listed = [n for n in listed if n not in ignored]
                skipped = deferred.get(target, {})
                if unit.features and set(skipped) & ignored:
                    raise ValueError(f"an ignored live test in the default run: {target}")
                command = [binary, "--test-threads=1", "--exact", *(() if unit.features else ("--include-ignored",)),
                           *(word for name in sorted(skipped) for word in ("--skip", name))]
                output = self.execute(job, command, package)
                passed = re.findall(r"^test (\S+)(?: - should panic)? \.\.\. ok$", output, re.M)
                result["targets"][target] = {"listed": listed, "live": sorted(skipped), "passed": passed}
                result["live"] += skipped.values()
            features = ["--features", unit.features] if unit.features else []
            self.execute(job, ["cargo", "test", "--locked", "-p", "sparq-zk-query", *features, "--doc",
                               *([] if features else ["--", "--include-ignored"])], root)
        else:
            target, name = self.live_name(unit.ident, unit.features)
            split_cases = unit.kind == "cases"
            ledger = job["tmp"] / "ledger.txt"
            output = self.execute(
                job, [self.binaries[unit.features][target], name, "--exact", "--include-ignored", "--test-threads=1", "--nocapture"],
                package, {"SPARQ_ZK_LIVE_LEDGER": str(ledger), **(selection if split_cases else {})})
            if not re.search(r"^test result: ok\. 1 passed; 0 failed; 0 ignored;", output, re.M):
                raise ValueError("the live test did not report one pass")
            result = {"ledger": ledger.read_text().splitlines()}
            if split_cases:
                result["cases"] = read_cases(cases.read_text())
        return result

    def attempt(self, unit: Unit, cpus: set[int], alone: bool) -> bool:
        """Run and record one unit. False asks for a repetition without company."""
        os.sched_setaffinity(0, cpus)  # This thread and the programs it starts.
        tmp = self.work / unit.slug
        shutil.rmtree(tmp, ignore_errors=True)
        (tmp / "t").mkdir(parents=True)
        shared = self.work / "crs"
        shared.mkdir(exist_ok=True)
        (tmp / "t/sparq_noir_query_crs").symlink_to(shared)
        log = self.evidence / f"{unit.slug}.log"
        log.unlink(missing_ok=True)
        start = time.monotonic()
        job = {"unit": unit, "tmp": tmp, "log": log, "process": None, "stop": "", "retry": False, "alone": alone,
               "start": start, "env": {**self.env, "TMPDIR": str(tmp / "t")}}
        with self.lock:
            self.running[unit.id] = job
        record = {"unit": unit.id, "shard": self.shard, "commit": self.commit, "status": "failed"}
        try:
            record |= self.run_unit(unit, job)
            record["status"] = "passed"
            check_record(unit, record)
        except Exception as error:  # noqa: BLE001 - one unit must not stop the shard
            record["status"], record["error"] = "failed", f"{type(error).__name__}: {error}"
        finally:
            with self.lock:
                del self.running[unit.id]
            shutil.rmtree(tmp, ignore_errors=True)
        if job["retry"] and record["status"] != "passed":
            print(f"REPEAT ALONE  {unit.id}: memory ran low", flush=True)
            return False
        record["minutes"] = round((time.monotonic() - start) / 60, 1)
        self.save(unit, record)
        print(f"{record['status'].upper():7} {record['minutes']:7.1f} min  {unit.id}  {record.get('error', '')}", flush=True)
        if record["status"] != "passed":
            tail = log.read_text(errors="replace")[-6000:] if log.exists() else ""
            print(f"--- end of {log.name}\n{tail}\n---", flush=True)
        return True

    def save(self, unit: Unit, record: dict) -> None:
        path = self.evidence / f"{unit.slug}.json"
        staged = path.with_suffix(".tmp")
        staged.write_text(json.dumps(record))
        staged.replace(path)

    def stop(self, job: dict, reason: str, retry: bool = False) -> None:
        with self.lock:
            if job["stop"]:
                return
            job["stop"], job["retry"] = reason, retry
            if job["process"] is not None:
                try:
                    os.killpg(job["process"].pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass

    def supervise(self, finished: threading.Event) -> None:
        while not finished.wait(2):
            now = time.monotonic()
            with self.lock:
                jobs = sorted(self.running.values(), key=lambda j: j["start"])
            for job in jobs:
                if now > self.deadline:
                    self.stop(job, "the shard ran out of time; re-run the failed jobs to continue")
                elif now - job["start"] > self.timeout * 60:
                    self.stop(job, f"timed out after {self.timeout} minutes")
            if available_memory() < self.LOW_MEMORY_KIB and len(jobs) > 1 and not any(j["stop"] for j in jobs):
                self.stop(jobs[-1], "memory ran low", retry=True)

    def run(self, units: list[Unit], workers: int) -> None:
        cpus = sorted(os.sched_getaffinity(0))
        workers = max(1, min(workers, len(cpus)))
        queue, alone = list(units), []

        def worker(cpu: int, pending: list[Unit], repeated: bool) -> None:
            while True:
                with self.lock:
                    if not pending or time.monotonic() > self.deadline:
                        return
                    crowded = self.active and available_memory() < self.START_MEMORY_KIB
                    unit = None if crowded else pending.pop(0)
                    self.active += not crowded
                if unit is None:
                    time.sleep(5)
                    continue
                finished_unit = self.attempt(unit, {cpu}, repeated)
                with self.lock:
                    self.active -= 1
                    if not finished_unit:
                        alone.append(unit)

        finished = threading.Event()
        supervisor = threading.Thread(target=self.supervise, args=(finished,), daemon=True)
        supervisor.start()
        for pending, count in ((queue, workers), (alone, 1)):
            threads = [threading.Thread(target=worker, args=(cpus[i], pending, pending is alone)) for i in range(count)]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join()
        finished.set()
        supervisor.join()
        for unit in queue + alone:
            self.save(unit, {"unit": unit.id, "shard": self.shard, "commit": self.commit, "status": "not run",
                             "error": "the shard ran out of time; re-run the failed jobs to continue"})


def summary(title: str, units: list[Unit], records: dict[str, dict], problems: list[str]) -> None:
    counts = Counter(records.get(u.id, {}).get("status", "no record") for u in units)
    lines = [f"### {title}", "", ", ".join(f"{n} {status}" for status, n in sorted(counts.items())) or "no work units",
             "", "| status | minutes | work unit | detail |", "| --- | ---: | --- | --- |"]
    order = sorted(units, key=lambda u: (records.get(u.id, {}).get("status") == "passed", u.id))
    for unit in order:
        record = records.get(unit.id, {})
        detail = str(record.get("error", "")).replace("|", "\\|").replace("\n", " ")[:300]
        lines.append(f"| {record.get('status', 'no record')} | {record.get('minutes', '')} | `{unit.id}` | {detail} |")
    if problems:
        lines += ["", "Problems:", *(f"- {problem}" for problem in problems)]
    text = "\n".join(lines) + "\n"
    print(text, flush=True)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as file:
            file.write(text)


def write_ledger(records: dict[str, dict]) -> None:
    """Join the unit ledgers in the job's ledger for the independent gate check."""
    path = os.environ.get("SPARQ_ZK_LIVE_LEDGER")
    if path:
        lines = [line for name in sorted(records) if records[name].get("status") == "passed"
                 for line in records[name].get("ledger", [])]
        Path(path).write_text("".join(line + "\n" for line in lines))


def run_units(root: Path, args: argparse.Namespace) -> int:
    units = selected_units(root, args.shard, args.only, args.profile)
    title = f"Query shard {args.shard}" + (f", PARTIAL selection {args.only!r}" if args.only else "")
    if args.profile == REPRESENTATIVE:
        title = f"Representative agreement shard {args.shard}: a SUBSET, not full evidence"
    if args.list:
        for unit in units:
            print(f"{unit.weight:4} {unit.id}")
        return 0
    evidence = args.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    commit = revision(root)
    runner = Runner(root, evidence, commit, args.shard, args.unit_timeout, time.monotonic() + args.deadline * 60)
    # A re-run of this shard keeps the units that already passed at this revision.
    # Records of a modified tree say nothing about its current state.
    previous = {} if modified(root) else load_records(evidence)[0]
    kept = set()
    for unit in units:
        try:
            record = previous[unit.id]
            if record["commit"] == commit:
                check_record(unit, record)
                kept.add(unit.id)
        except (KeyError, ValueError, TypeError, AttributeError):
            pass
    pending = [u for u in units if u.id not in kept]
    print(f"{title}: {len(pending)} work units to run, {len(kept)} already recorded at {commit}", flush=True)
    if pending:
        runner.prepare(pending)
        runner.run(pending, args.workers)
    shutil.rmtree(runner.work, ignore_errors=True)
    problems, records = check_evidence(root, evidence, commit, args.shard, args.only, args.profile)
    write_ledger(records)
    summary(title, units, records, problems)
    return 1 if problems else 0


def run_aggregate(root: Path, args: argparse.Namespace) -> int:
    title = f"PARTIAL query run, selection {args.only!r}: not full evidence" if args.only else "Full query profile"
    if args.of == REPRESENTATIVE:
        title = "Representative compiler agreement: a SUBSET, not full evidence"
    selected = selected_units(root, None, args.only, args.of)
    problems, records = check_evidence(root, args.evidence.resolve(), revision(root), None, args.only, args.of)
    if args.shard_result != "success":
        problems.append(f"the shard matrix ended with {args.shard_result!r}")
    for index, units in enumerate(partition(selected, args.shards), 1):
        for unit in units:
            recorded = records.get(unit.id, {}).get("shard", f"{index}/{args.shards}")
            if recorded != f"{index}/{args.shards}":
                problems.append(f"{unit.id}: recorded by shard {recorded}, assigned to {index}/{args.shards}")
    write_ledger(records)
    summary(title, selected, records, problems)
    if not problems and not args.only and args.of == "full":
        print("OK: the merged evidence equals the complete full inventory.")
    return 1 if problems else 0


def run_hosted(root: Path, args: argparse.Namespace) -> int:
    commands = steps(root, "hosted")
    if args.list:
        for command, cwd in commands:
            print(cwd.relative_to(root), *command)
        return 0
    env = os.environ.copy()
    for name in CASE_ENV:
        env.pop(name, None)
    env["RAYON_NUM_THREADS"] = "1"
    env["SPARQ_NOIR_QUERY_PROOF_PROFILE"] = "smoke"
    env["SPARQ_NOIR_QUERY_SEED"] = "0"
    pinned = []
    for command, cwd in commands:
        if single_cpu(command):
            pinned.append((command, cwd))
            continue
        print("Running", cwd.relative_to(root), *command, flush=True)
        if command[:2] == ["nargo", "test"] and cwd == root / CORE:
            listing = subprocess.run([*command, "--list-tests"], cwd=cwd, env=env,
                                     text=True, capture_output=True, check=True)
            check_noir_listing(listing.stdout)
            check_policy_listing(listing.stdout)
        subprocess.run(command, cwd=cwd, env=env, check=True)
    run_pinned(pinned, env, root)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("profile", choices=("hosted", "full", REPRESENTATIVE, "aggregate"))
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--list", action="store_true", help="print the commands or work units and exit")
    parser.add_argument("--of", choices=("full", REPRESENTATIVE), default="full", help="aggregate: the profile of the run")
    parser.add_argument("--shard", default="1/1", help="full, representative: run shard i/N (default: %(default)s)")
    parser.add_argument("--shards", type=int, default=FULL_SHARDS, help="aggregate: the shard count of the run")
    parser.add_argument("--shard-result", default="success", help="aggregate: the result of the shard matrix")
    parser.add_argument("--only", default="", help="select work units by regular expression; the run is partial")
    parser.add_argument("--evidence", type=Path, help="directory of the work unit records")
    parser.add_argument("--workers", type=int, default=3, help="work units to run at once (default: %(default)s)")
    parser.add_argument("--unit-timeout", type=int, default=150, help="minutes for one work unit (default: %(default)s)")
    parser.add_argument("--deadline", type=int, default=315, help="minutes for the whole shard (default: %(default)s)")
    args = parser.parse_args()
    root = args.root.resolve()
    if not args.list and os.environ.get("SPARQ_ZK_ALLOW_MISSING_TOOLCHAIN") not in (None, "", "0"):
        raise ValueError("query toolchain profile requires live tools")
    if args.profile != "hosted" and not args.list and args.evidence is None:
        parser.error("--evidence is required")
    return {"hosted": run_hosted, "aggregate": run_aggregate}.get(args.profile, run_units)(root, args)


if __name__ == "__main__":
    sys.exit(main())
