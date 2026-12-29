#!/usr/bin/env python3
"""Select the short exact suite and check named results from the full suites."""

import argparse
from collections import Counter
import re
import sys


# These tests dominate process-per-test runs, so ci-fast leaves them to
# both full suites on main while keeping the two whole exchanges in the gate.
DEFERRED = """
artifacts::tests::mutations::point_bytes_match_checked_canonical_decoding
artifacts::tests::owner_registration_and_witness_independent_prefetch
artifacts::tests::rotation::rotated_keys_share_only_identical_local_templates
joint::tests::a_constant_that_depends_on_several_holders
joint::tests::a_join_across_holders
joint::tests::a_party_that_sends_wrong_messages_gets_no_false_evidence
joint::tests::a_sum_over_three_holders
joint::tests::a_threshold_on_the_total_of_four_holders
joint::tests::unsupported_requests_are_refused_before_any_contribution
plan::eval::order::tests::the_top_row_is_the_smallest_live_one
prover::tests::pools_of_any_size_agree
tests::bags::breadth_constraints
tests::bags::domains::indexed_count_proofs_match_engine
tests::bags::domains::indexed_proofs_cover_padded_and_full_selections
tests::bags::domains::language_emptiness_and_datatype_are_independent
tests::bags::every_operator_constrained
tests::bags::exchange_and_layout
tests::bags::few_rows::small_pages_and_directories_need_it_last
tests::bags::few_rows::three_text_credentials_answer_like_the_engine
tests::bags::few_rows::two_text_credentials_answer_like_the_engine
tests::bags::malformed::an_unused_row_never_joins_a_group
tests::bags::masks_and_absence
tests::bags::windows::canonical::mixed_lookups_and_inactive_constants_match_issued_answers
tests::bags::windows::canonical::pages::every_operator_can_supply_a_page_key
tests::bags::windows::canonical::pages::ordered_page_lookup_pairs_use_one_document
tests::bags::windows::numeric_ranks_precede_dictionary_ties_at_every_cut
tests::bags::windows::products::product_rounding_and_written_scale_match_plain_rows
tests::calendar_agreement
tests::checks::age_and_issuer_proofs_cover_empty_and_populated_name_views
tests::linkable::canonical_pair_order_and_all_slot_checks
""".split()

NATIVE = DEFERRED + """
tests::bags::domains::admission_precedes_selection
tests::bags::admission_and_shape
tests::bags::duplicate_select_exchange_matches_engine
tests::bags::few_rows::dates_of_several_credentials_need_few_rows
tests::bags::few_rows::nine_statements_are_outside
tests::bags::few_rows::the_setup_names_the_lowering_and_proves_the_answer
tests::bags::few_rows::three_numeric_credentials_answer_like_the_engine
tests::bags::few_rows::two_numeric_credentials_answer_like_the_engine
tests::bags::few_rows::unread_statements_count
tests::bags::windows::canonical::pages::ordered_page_admission_follows_the_key_operands
artifacts::decode::recover::tests::fixed_exponent_and_roots_match_arkworks
artifacts::decode::recover::tests::noncanonical_twist_components_fail_before_the_subgroup_check
artifacts::decode::recover::tests::random_twist_signs_and_encodings_match_arkworks
artifacts::decode::recover::tests::signs_infinity_and_coordinate_boundaries
artifacts::decode::tests::canonical_check_requires_the_exact_arkworks_body
artifacts::decode::tests::canonical_coordinates_flags_and_vector_sizes
artifacts::decode::tests::canonical_round_trip_catches_a_wrong_recovered_sign
artifacts::decode::tests::canonical_writes_consume_only_matching_chunks
artifacts::decode::tests::cofactor_components_fail_individually_and_at_block_boundaries
artifacts::decode::tests::exceptional_step_rechecks_the_entire_original_block
artifacts::decode::tests::full_blocks_tail_infinity_and_opposite_nonmembers
artifacts::decode::tests::individual_decisions_match_arkworks_and_integer_order
artifacts::decode::tests::twist_frobenius_matches_field_order_and_square
artifacts::matrix::tests::compacted_rows_release_duplicate_storage
artifacts::matrix::tests::real_rows_match_arkworks
artifacts::matrix::tests::random_symbolic_systems_match_arkworks
artifacts::matrix::tests::shared_rows_and_coefficient_cache_boundary
artifacts::matrix::tests::unused_nested_lc_changes_duplicate_handling
artifacts::sum::tests::dense_validation_batches_match_in_both_groups
artifacts::sum::tests::duplicate_and_opposite_buckets_match_arkworks
artifacts::sum::tests::every_validation_width_matches_arkworks
artifacts::sum::tests::independent_bases_with_repeats_match_arkworks
artifacts::sum::tests::signed_windows_reconstruct_across_limbs
artifacts::sum::tests::validation_sums_match_arkworks_in_both_groups
artifacts::tests::approval_checks_every_dimension_before_inlining
artifacts::tests::generation_refuses_before_inlining_but_finalizes_at_the_limit
artifacts::tests::synthesis_rejects_outlining_before_extraction
artifacts::tests::preview_includes_outlined_witnesses_and_rows
artifacts::tests::preview_keeps_symbolic_rows_and_matches_final_domains
artifacts::tests::setup_domain_rounding_crosses_the_budget
artifacts::tests::small_artifact_with_a_different_program_stops_before_extraction
artifacts::tests::canonical_key_and_owner_sanity
artifacts::tests::every_extended_key_element
artifacts::tests::mutations::accepted_body_edits_including_length_prefixes_are_canonical
artifacts::tests::mutations::cold_pin_mismatch_stops_before_point_decoding
artifacts::tests::mutations::coordinated_domain_lengths_still_require_the_local_template
artifacts::tests::mutations::coordinated_query_lengths_still_require_the_local_template
artifacts::tests::mutations::every_prefix_bit_and_neighbor_requires_matching_payload
artifacts::tests::mutations::matching_pin_still_requires_the_complete_body_and_local_shape
artifacts::tests::mutations::program_header_edits_require_a_canonical_compilable_ask
artifacts::tests::mutations::single_bit_header_changes_require_a_canonical_shape
artifacts::tests::production_key_perturbations
artifacts::tests::rotation::subject_binding_requires_a_separate_template
artifacts::tests::template_identity_includes_source_and_parameters
joint::shares::tests::bits_of_every_size
joint::shares::tests::every_summand_leaves_with_a_fresh_mask
joint::shares::tests::runs_of_every_length
joint::tests::a_failed_check_opens_a_random_value
joint::tests::a_wrong_contribution_stops_before_anything_is_open
joint::tests::each_proof_has_new_blinders
joint::tests::parties_with_different_copies_stop_before_they_compute
joint::tests::the_verifier_reads_an_ordinary_presentation
prover::coins::tests::independent_os_masks_reject_without_reducing
prover::coins::tests::repeated_entropy_is_bound_to_every_input
prover::map::tests::checks_every_row_including_repeated_forms
prover::tests::fresh_blinding_and_wrong_witness
tests::e2e
tests::checks::checked_exchange
plan::eval::compact::tests::a_slot_without_a_credential_has_no_rows
plan::eval::compact::tests::a_used_bit_is_a_bit
plan::eval::compact::tests::a_move_is_a_bit
plan::eval::compact::tests::matching_rows_keep_their_order_and_words
plan::eval::compact::tests::more_than_eight_rows_are_refused
plan::eval::compact::tests::other_routes_are_refused
plan::eval::compact::tests::other_words_are_refused
plan::eval::compact::tests::weights_of_the_outputs_determine_the_count
plan::eval::registry::tests::page_words_are_the_signed_ones
pq::credential::tests::tree_openings_are_exact
tests::registry::registry_proofs_verify_and_bind_everything
tests::registry::registry_presentation_service
oversized_setup_reports_the_size_before_refusing_admission_and_generation
""".split()

CANONICAL = """
max_spelling_controls_having_across_subjects
subject_cut_uses_object_then_iri_across_slots
tied_sequences_do_not_depend_on_the_slot_bound_or_page
masked_values_keep_their_encounter_order_through_release
construct_scans_charge_only_the_template_dependencies
quantity_aliases_follow_the_original_object_until_a_scope_boundary
distinct_inherits_the_first_complete_rank_even_if_the_key_is_hidden
raw_prefix_iris_and_long_iri_copies_keep_the_compact_order
a_primary_subject_key_does_not_replace_the_object_tie_break
an_iri_subject_guarantee_permits_a_complete_public_sort
fixed_subject_and_exported_copies_keep_quantity_order
visible_object_rank_uses_its_projected_position
no_identity_order_across_unknown_sources
subject_aliases_cover_pages_in_either_direction
private_pages_check_the_effective_order_operand
order_ignores_unrelated_lookups
fractional_and_iri_branches_can_order_pages
projected_page_keys_use_legal_scan_terms
private_cuts_respect_conjunctive_filter_constants
fixed_subject_and_trimmed_orders_reject_swapped_rows
restricted_pages_keep_the_varying_branch
unbound_columns_are_identical_on_ties
sample_subquery_starts_with_its_own_scope
bound_copies_share_public_sort_and_count_demand
lookup_keys_order_the_issued_rows
bound_fallbacks_keep_the_direct_matrix
distinct_subject_cuts
count_discards_ranks_but_keeps_distinct_membership
object_copies_use_one_public_tie_or_one_signed_key
error_and_zero_are_distinct_sort_keys
pages::ordered_page_admission_follows_the_key_operands
pages::ordered_page_lookup_pairs_use_one_document
pages::every_operator_can_supply_a_page_key
request_policy_does_not_change_ordered_admission
ordered_filters_keep_boolean_requirements_in_scope
ordered_values_keep_rows_with_a_required_lookup
ordered_pages_follow_only_live_bindings
independent_type_lookups_keep_ordered_pages
ordered_pages_enforce_signed_times_and_issuer_selection
""".split()

COMPACT = [f"tests::bags::windows::canonical::{name}" for name in CANONICAL] + """
tests::bags::windows::extrema::construct_cut_distinguishes_subjects_with_the_same_object
tests::bags::windows::aggregates::sum_and_avg_follow_the_engines_missing_variable_rule
plan::bounds::a_missing_domain_cannot_establish_tie_order
""".split()

ORDERED_JSON = """
plan::release::canonical_json_blank_node_ties_use_sorted_object_keys
service::canonical_json_request_matches_the_default_profile
service::profile_screen_precedes_setup_and_requires_one_unambiguous_method
service::canonical_json_select_preserves_row_order_and_multiplicity
tests::bags::canonical_json_numeric_variable_names_and_utf8
tests::bags::canonical_json_construct_round_trip
""".split()

SUITES = {"native": NATIVE, "compact": COMPACT, "ordered-json": ORDERED_JSON}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=[*SUITES, "pr-filter"])
    args = parser.parse_args()

    if args.suite == "pr-filter":
        print("not (" + " + ".join(f"test(={name})" for name in DEFERRED) + ")")
        return

    # Cargo may print separate summaries for the library, integration tests
    # and doctests. An empty target is fine, an empty run is not.
    passed = Counter()
    nonempty = False
    ignored = []
    for line in sys.stdin:
        print(line, end="", flush=True)
        if match := re.fullmatch(r"test (\S+) \.\.\. ok\n?", line):
            passed[match[1]] += 1
        if re.match(r"test result: ok\. [1-9][0-9]* passed;", line):
            nonempty = True
        if match := re.match(r"test (.+?) \.\.\. ignored", line):
            ignored.append(match[1])

    if not nonempty:
        sys.exit("Missing a successful nonempty test summary")
    if ignored:
        sys.exit("The full suites run every test, but these were ignored\n" + "\n".join(ignored))
    missing = [name for name in SUITES[args.suite] if passed[name] != 1]
    if missing:
        sys.exit("Expected one passing result for each of these tests\n" + "\n".join(missing))


if __name__ == "__main__":
    main()
