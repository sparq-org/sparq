//! Unit + adversarial tests (noir-testing conventions: accept path plus one
//! `should_fail_with` per distinct rejection clause, message-matched so each
//! test pins WHICH clause caught the lie -- noir-circuit-patterns
//! "Adversarial-prover testing").
//!
//! Cross-vector chain: the constants below are the `nargo execute` vectors
//! from `crates/sparq-zk/tests/poseidon2_noir_cross.rs` (fixture
//! `tests/fixtures/noir_poseidon2/`). Asserting them here proves
//! `compose_core` hashes through the exact function the Rust commitment
//! pipeline ports -- the bit-compatibility requirement for commitment
//! recomputation in-circuit.

use crate::derivation::{
    derivation_check, RULE_LEAF, RULE_RDFS11, RULE_RDFS2, RULE_RDFS3, RULE_RDFS5, RULE_RDFS7,
    RULE_RDFS9, row_present_in, rule_shape_ok,
};
use crate::filter_float::{filter_f64_check, filter_f64_composable_check};
use crate::order;
use crate::filter_int::{filter_int_check, filter_int_check_blackbox, OP_EQ, OP_GE, OP_GT, OP_LE, OP_LT, OP_NE};
use crate::filter_signed::{filter_decimal_check, filter_signed_int_check, signed_int_encoding};
use crate::n3::{
    BUILTIN_DIFFERENCE, BUILTIN_EQUAL_TO, BUILTIN_GREATER_THAN, BUILTIN_LESS_THAN, BUILTIN_MAX,
    BUILTIN_NONE, BUILTIN_NOT_GREATER_THAN, BUILTIN_NOT_LESS_THAN, BUILTIN_PRODUCT, BUILTIN_SUM,
    n3_derivation_check, rule_leaf, SLOT_CONST, SLOT_VAR,
};
use crate::hashes::{commit_fold, h2, h3, h4, TYPE_CODE_LITERAL};
use crate::join::{JOIN_DOMAIN, join_eq_check, join_value_commitment};
use crate::path::path_reach_check;
use crate::revoke::{
    revoke_hidden_ref_check, revoke_unset_check, revoke_unset_check_committed,
    SIG_DOMAIN_ACCEPTED_STATUS_LEAF, SIG_DOMAIN_STATUS_IDX_COMMIT, SIG_DOMAIN_STATUS_REF_COMMITMENT,
};
use crate::sameas::{canon_of, sameas_entails_row};
use crate::scan::{PatternSpec, scan_check};

// ---------------------------------------------------------------------------
// Cross-vectors (sparq-zk fixture outputs, nargo 1.0.0-beta.21).
// ---------------------------------------------------------------------------

#[test]
fn commit_fold_matches_sparq_zk_cross_vectors() {
    // Poseidon2::hash([1], 1) ... ([1,2,3,4], 4) -- the h2/h3 layers and small
    // folds.
    assert_eq(
        commit_fold([1], 1),
        0x168758332d5b3e2d13be8048c8011b454590e06c44bce7f702f09103eef5a373,
    );
    assert_eq(h2(1, 2), 0x038682aa1cb5ae4e0a3f13da432a95c77c5c111f6f030faf9cad641ce1ed7383);
    assert_eq(h3(1, 2, 3), 0x23864adb160dddf590f1d3303683ebcb914f828e2635f6e85a32f0a1aecd3dd8);
    assert_eq(
        commit_fold([1, 2, 3, 4], 4),
        0x130bf204a32cac1f0ace56c78b731aa3809f06df2731ebcf6b3464a15788b1b9,
    );
    assert_eq(
        commit_fold([5, 6, 7, 8, 9, 10, 11], 7),
        0x0ceb49bb97a406f119fcceb666e68b0acb48c286d9e011a4fa9427cd49989db5,
    );
    // The 40-leaf commitment-scale fold.
    let mut leaves: [Field; 40] = [0; 40];
    for i in 0..40 {
        leaves[i] = (i as Field) + 1;
    }
    assert_eq(
        commit_fold(leaves, 40),
        0x046964eee810ddedae9085f126317d43ad22b719fedfba0a78a1de86795dffee,
    );
}

#[test]
fn commit_fold_padding_slots_do_not_enter_the_commitment() {
    // The (k, n) bucket property: a graph of 4 triples committed inside an
    // N = 8 circuit bucket must produce the SAME commitment the Rust
    // pipeline computed over exactly 4 leaves -- and garbage in padding slots
    // must not matter.
    let exact = commit_fold([1, 2, 3, 4], 4);
    assert_eq(commit_fold([1, 2, 3, 4, 0, 0, 0, 0], 4), exact);
    assert_eq(commit_fold([1, 2, 3, 4, 99, 77, 55, 33], 4), exact);
    // ...and the count is domain-separating (length-bearing IV).
    assert(commit_fold([1, 2, 3, 4, 0, 0, 0, 0], 5) != exact);
}

// ---------------------------------------------------------------------------
// scan_check -- accept + adversarial. Tiny (K=2, N=4, R=2) monomorphisation.
// ---------------------------------------------------------------------------

// Test universe: term encodings are arbitrary nonzero field elements; what
// matters to the relation is equality structure, not provenance.
global S1: Field = 101;
global P: Field = 7;
global O1: Field = 201;
global S2: Field = 102;
global O2: Field = 202;
global P_OTHER: Field = 8;

fn test_graphs() -> ([[[Field; 3]; 4]; 2], [Field; 2], [Field; 2]) {
    // [OPUS-4.8] sq-7p9c: the fixture's per-graph witnesses are laid out in
    // CANONICAL ascending-commitment order, the same canonicalisation a real host
    // builder performs (scan.nr step 1b / plan S2.5): `scan_check` now requires the
    // PUBLIC `commitments` array STRICTLY INCREASING (`commitments[0] < ...`, the
    // distinct-graph guard added by #95 that closes the duplicate-inclusion / COUNT
    // forgery class). `commit_fold` is hash-like, so a graph's commitment value is
    // unrelated to its content "size" -- the single-triple graph { (S2,P,O2) }
    // happens to commit to the SMALLER field element than the two-triple graph
    // { (S1,P,O1), (S1,P_OTHER,O2) }, so the single-triple graph is graph 0 and the
    // two-triple graph is graph 1. Graphs are an unordered set keyed by commitment,
    // so reordering them (with the matching `counts` and disclosed `rows`) does NOT
    // change the proved statement -- only the now-canonical index assignment, which
    // every per-test attribution array below tracks. The trailing assert pins the
    // ordering invariant so this fixture fails LOUDLY (not the circuit's strict-order
    // assert silently) if an encoding edit ever flips the natural order again.
    //
    // Graph 0: { (S2, P, O2) }                    -- 1 active slot.
    // Graph 1: { (S1, P, O1), (S1, P_OTHER, O2) } -- 2 active slots.
    let enc: [[[Field; 3]; 4]; 2] = [
        [[S2, P, O2], [0, 0, 0], [0, 0, 0], [0, 0, 0]],
        [[S1, P, O1], [S1, P_OTHER, O2], [0, 0, 0], [0, 0, 0]],
    ];
    let counts: [Field; 2] = [1, 2];
    let mut commitments: [Field; 2] = [0, 0];
    for g in 0..2 {
        let mut leaves: [Field; 4] = [0; 4];
        for i in 0..4 {
            leaves[i] = h3(enc[g][i][0], enc[g][i][1], enc[g][i][2]);
        }
        commitments[g] = commit_fold(leaves, counts[g] as u32);
    }
    // [OPUS-4.8] Canonical-order invariant: the public commitments this fixture
    // hands to `scan_check` MUST already be strictly increasing (the circuit's
    // step-1b contract). If a future encoding change flips the natural order, this
    // asserts HERE -- a clear fixture bug -- rather than tripping the circuit's
    // "per-graph commitments not strictly increasing" guard inside an unrelated test.
    assert(
        commitments[0].lt(commitments[1]),
        "test_graphs fixture not in canonical ascending-commitment order",
    );
    (enc, counts, commitments)
}

fn p_pattern() -> PatternSpec {
    // ?s <P> ?o -- predicate constant, subject/object variables.
    PatternSpec { is_const: [false, true, false], const_enc: [0, P, 0] }
}

// Pattern ?s P ?o matches in BOTH graph 0 and graph 1 (test_graphs): the true
// attribution for the accept paths is therefore [true, true].
global ATTR_BOTH: [bool; 2] = [true, true];

#[test]
fn scan_accepts_complete_match_set() {
    let (enc, counts, commitments) = test_graphs();
    // Pattern ?s P ?o matches (S2,P,O2) in graph 0 and (S1,P,O1) in graph 1
    // (canonical ascending-commitment order, see test_graphs). Disclosed rows are
    // listed in that same graph order: graph-0 row first, then graph-1.
    let rows: [[Field; 3]; 2] = [[S2, P, O2], [S1, P, O1]];
    scan_check::<2, 4, 2>(commitments, p_pattern(), rows, 2, ATTR_BOTH, counts, enc);
}

#[test]
fn scan_accepts_constant_only_pattern_with_padding_rows() {
    let (enc, counts, commitments) = test_graphs();
    // Fully-constant pattern (an ASK-shaped membership): one matching row,
    // second row slot padded. (S2,P,O2) lives only in graph 0 (canonical
    // ascending-commitment order, see test_graphs), so the bound attribution is
    // [true, false].
    let pattern = PatternSpec { is_const: [true, true, true], const_enc: [S2, P, O2] };
    let rows: [[Field; 3]; 2] = [[S2, P, O2], [0, 0, 0]];
    scan_check::<2, 4, 2>(commitments, pattern, rows, 1, [true, false], counts, enc);
}

// [OPUS-4.8] audit #8: the per-graph attribution is constrained to the true
// matched-graph set. Lying in EITHER direction is rejected.
#[test(should_fail_with = "attribution does not match the proved source graphs")]
fn scan_rejects_attribution_understated() {
    // The [[0],[0]] collapse-two-graphs lie at the circuit level: the pattern
    // matches in graph 1 too (it holds (S1,P,O1)), but the prover claims
    // attribution[1] = false to hide the cross-graph source. The true attribution
    // is [true, true]; [true, false] understates the genuinely-matching graph 1.
    let (enc, counts, commitments) = test_graphs();
    let rows: [[Field; 3]; 2] = [[S1, P, O1], [S2, P, O2]];
    scan_check::<2, 4, 2>(
        commitments,
        p_pattern(),
        rows,
        2,
        [true, false],
        counts,
        enc,
    );
}

#[test(should_fail_with = "attribution does not match the proved source graphs")]
fn scan_rejects_attribution_overstated() {
    // Claiming a graph contributes when it does not is also rejected (exact
    // matched set, not a superset). (S2,P,O2) lives only in graph 0, so the true
    // attribution is [true, false]; [true, true] overstates the non-matching
    // graph 1.
    let (enc, counts, commitments) = test_graphs();
    let pattern = PatternSpec { is_const: [true, true, true], const_enc: [S2, P, O2] };
    let rows: [[Field; 3]; 2] = [[S2, P, O2], [0, 0, 0]];
    scan_check::<2, 4, 2>(commitments, pattern, rows, 1, [true, true], counts, enc);
}

#[test(should_fail_with = "graph commitment mismatch")]
fn scan_rejects_tampered_commitment() {
    let (enc, counts, mut commitments) = test_graphs();
    commitments[0] += 1;
    let rows: [[Field; 3]; 2] = [[S1, P, O1], [S2, P, O2]];
    scan_check::<2, 4, 2>(commitments, p_pattern(), rows, 2, ATTR_BOTH, counts, enc);
}

#[test(should_fail_with = "graph commitment mismatch")]
fn scan_rejects_tampered_graph_content() {
    let (mut enc, counts, commitments) = test_graphs();
    // Suppress a committed triple by overwriting an active slot ("license:
    // suspended" hiding, plan S1.1) -- the fold no longer reproduces C. Here we
    // overwrite graph 1's first active slot (S1,P,O1); the step-1 recompute of
    // graph 1's commitment then mismatches BEFORE any row/attribution check.
    enc[1][0] = [S1, P_OTHER, O1];
    let rows: [[Field; 3]; 2] = [[S2, P, O2], [0, 0, 0]];
    scan_check::<2, 4, 2>(
        commitments,
        p_pattern(),
        rows,
        1,
        [true, false],
        counts,
        enc,
    );
}

#[test(should_fail_with = "matching triple missing from disclosed rows")]
fn scan_rejects_suppressed_row() {
    let (enc, counts, commitments) = test_graphs();
    // Graph 0's match (S2,P,O2) is suppressed (only (S1,P,O1) disclosed):
    // completeness sweep must catch the undisclosed matching slot.
    let rows: [[Field; 3]; 2] = [[S1, P, O1], [0, 0, 0]];
    scan_check::<2, 4, 2>(commitments, p_pattern(), rows, 1, ATTR_BOTH, counts, enc);
}

#[test(should_fail_with = "disclosed row not in any committed graph")]
fn scan_rejects_fabricated_row() {
    let (enc, counts, commitments) = test_graphs();
    // The whole answer for `S1 P ?o`, and a row that matches the pattern but is in NO
    // committed graph.
    let rows: [[Field; 3]; 2] = [[S1, P, O1], [S1, P, 998]];
    let of_s1 = PatternSpec { is_const: [true, true, false], const_enc: [S1, P, 0] };
    scan_check::<2, 4, 2>(commitments, of_s1, rows, 2, [false, true], counts, enc);
}

#[test(should_fail_with = "disclosed row does not match the pattern")]
fn scan_rejects_off_pattern_row() {
    let (enc, counts, commitments) = test_graphs();
    // A committed triple that does NOT match the pattern's constant slot.
    let rows: [[Field; 3]; 2] = [[S1, P, O1], [S1, P_OTHER, O2]];
    scan_check::<2, 4, 2>(commitments, p_pattern(), rows, 2, ATTR_BOTH, counts, enc);
}

#[test(should_fail_with = "matching triple missing from disclosed rows")]
fn scan_rejects_inactive_row_padding_as_disclosure() {
    let (enc, counts, commitments) = test_graphs();
    // The matching triples are in the row array but row_count hides one:
    // padding rows must NOT satisfy completeness.
    let rows: [[Field; 3]; 2] = [[S1, P, O1], [S2, P, O2]];
    scan_check::<2, 4, 2>(commitments, p_pattern(), rows, 1, ATTR_BOTH, counts, enc);
}

#[test(should_fail_with = "count exceeds circuit bucket")]
fn scan_rejects_oversized_count() {
    let (enc, _, commitments) = test_graphs();
    let rows: [[Field; 3]; 2] = [[S1, P, O1], [S2, P, O2]];
    scan_check::<2, 4, 2>(commitments, p_pattern(), rows, 2, ATTR_BOTH, [5, 1], enc);
}

#[test(should_fail_with = "count exceeds circuit bucket")]
fn scan_rejects_oversized_row_count() {
    let (enc, counts, commitments) = test_graphs();
    let rows: [[Field; 3]; 2] = [[S1, P, O1], [S2, P, O2]];
    scan_check::<2, 4, 2>(commitments, p_pattern(), rows, 3, ATTR_BOTH, counts, enc);
}

// One graph with `count` of two facts, and up to two disclosed rows, for the pattern
// `?s ?p ?o` that every fact matches.
fn scan_one_graph(enc: [[Field; 3]; 2], count: Field, rows: [[Field; 3]; 2], row_count: Field) {
    let leaves = enc.map(|t: [Field; 3]| h3(t[0], t[1], t[2]));
    let everything = PatternSpec { is_const: [false; 3], const_enc: [0; 3] };
    scan_check::<1, 2, 2>(
        [commit_fold(leaves, count as u32)], everything, rows, row_count, [true], [count], [enc],
    );
}

// Every slot is in use, for facts and for rows.
#[test]
fn scan_accepts_a_full_graph() {
    let enc = [[S1, P, O1], [S2, P, O2]];
    scan_one_graph(enc, 2, [enc[1], enc[0]], 2);
}

// The slots behind the facts and behind the rows are no facts and no rows, whatever they
// hold.
#[test]
fn scan_ignores_padding_that_matches() {
    scan_one_graph([[S1, P, O1], [S2, P, O2]], 1, [[S1, P, O1], [9, 9, 9]], 1);
}

// FORGE: a fact in the first slot behind the committed ones.
#[test(should_fail_with = "disclosed row not in any committed graph")]
fn scan_rejects_a_row_from_padding() {
    scan_one_graph([[S1, P, O1], [S2, P, O2]], 1, [[S1, P, O1], [S2, P, O2]], 2);
}

// FORGE: a row that differs from the only fact in one term.
#[test(should_fail_with = "disclosed row not in any committed graph")]
fn scan_rejects_a_row_with_another_subject() {
    scan_one_graph([[S1, P, O1], [0; 3]], 1, [[S1, P, O1], [S2, P, O1]], 2);
}

#[test(should_fail_with = "disclosed row not in any committed graph")]
fn scan_rejects_a_row_with_another_predicate() {
    scan_one_graph([[S1, P, O1], [0; 3]], 1, [[S1, P, O1], [S1, P_OTHER, O1]], 2);
}

#[test(should_fail_with = "disclosed row not in any committed graph")]
fn scan_rejects_a_row_with_another_object() {
    scan_one_graph([[S1, P, O1], [0; 3]], 1, [[S1, P, O1], [S1, P, O2]], 2);
}

// FORGE: two facts match and differ in one term. The prover discloses one of them.
#[test(should_fail_with = "matching triple missing from disclosed rows")]
fn scan_rejects_a_suppressed_subject() {
    scan_one_graph([[S1, P, O1], [S2, P, O1]], 2, [[S1, P, O1], [0; 3]], 1);
}

#[test(should_fail_with = "matching triple missing from disclosed rows")]
fn scan_rejects_a_suppressed_predicate() {
    scan_one_graph([[S1, P, O1], [S1, P_OTHER, O1]], 2, [[S1, P, O1], [0; 3]], 1);
}

#[test(should_fail_with = "matching triple missing from disclosed rows")]
fn scan_rejects_a_suppressed_object() {
    scan_one_graph([[S1, P, O1], [S1, P, O2]], 2, [[S1, P, O1], [0; 3]], 1);
}

// FORGE: one graph counted twice.
#[test(should_fail_with = "number out of range, or digits of another number")]
fn scan_rejects_the_same_graph_twice() {
    let (enc, counts, commitments) = test_graphs();
    scan_check::<2, 4, 2>(
        [commitments[1]; 2],
        p_pattern(),
        [[S1, P, O1], [0; 3]],
        1,
        ATTR_BOTH,
        [counts[1]; 2],
        [enc[1]; 2],
    );
}

// ---------------------------------------------------------------------------
// filter_int -- accept + adversarial.
// ---------------------------------------------------------------------------

/// Test-side replica of the operand binding (digits -> Enc). The
/// NON-circular anchor for this construction is the Rust e2e
/// (crates/sparq-zk-compose), which computes `operand_enc` via
/// `sparq_zk::encode` and proves against these circuits.
fn enc_int_literal<let D: u32>(digits: [u8; D]) -> Field {
    let suffix: [u8; 44] = "^^<http://www.w3.org/2001/XMLSchema#integer>".as_bytes();
    let mut token: [u8; D + 46] = [0; D + 46];
    token[0] = 34;
    for i in 0..D {
        token[i + 1] = digits[i];
    }
    token[D + 1] = 34;
    for i in 0..44 {
        token[D + 2 + i] = suffix[i];
    }
    let digest: [u8; 32] = std::hash::blake3(token);
    let mut hs: Field = 0;
    for i in 1..32 {
        hs = hs * 256 + (digest[i] as Field);
    }
    h2(TYPE_CODE_LITERAL, hs)
}

#[test]
fn filter_int_all_ops_verdicts() {
    let digits: [u8; 2] = [50, 53]; // "25"
    let enc = enc_int_literal(digits);
    // 25 vs 18: lt false, le false, gt true, ge true, eq false, ne true.
    filter_int_check::<2>(enc, OP_LT, 18, false, digits);
    filter_int_check::<2>(enc, OP_LE, 18, false, digits);
    filter_int_check::<2>(enc, OP_GT, 18, true, digits);
    filter_int_check::<2>(enc, OP_GE, 18, true, digits);
    filter_int_check::<2>(enc, OP_EQ, 18, false, digits);
    filter_int_check::<2>(enc, OP_NE, 18, true, digits);
    // Boundary: 25 vs 25.
    filter_int_check::<2>(enc, OP_GE, 25, true, digits);
    filter_int_check::<2>(enc, OP_GT, 25, false, digits);
    filter_int_check::<2>(enc, OP_EQ, 25, true, digits);
}

#[test]
fn filter_int_verdicts_below_the_bound() {
    let digits: [u8; 2] = [50, 53]; // "25"
    let enc = enc_int_literal(digits);
    filter_int_check::<2>(enc, OP_LT, 26, true, digits);
    filter_int_check::<2>(enc, OP_LE, 26, true, digits);
    filter_int_check::<2>(enc, OP_LE, 25, true, digits);
    filter_int_check::<2>(enc, OP_LT, 25, false, digits);
    filter_int_check::<2>(enc, OP_GT, 26, false, digits);
    filter_int_check::<2>(enc, OP_GE, 26, false, digits);
    filter_int_check::<2>(enc, OP_EQ, 26, false, digits);
    filter_int_check::<2>(enc, OP_NE, 26, true, digits);
    filter_int_check::<2>(enc, OP_NE, 25, false, digits);
}

#[test]
fn filter_int_single_digit_zero_is_canonical() {
    let digits: [u8; 1] = [48]; // "0"
    let enc = enc_int_literal(digits);
    filter_int_check::<1>(enc, OP_LT, 1, true, digits);
}

#[test(should_fail_with = "filter verdict mismatch")]
fn filter_int_rejects_lying_verdict() {
    let digits: [u8; 2] = [49, 55]; // "17"
    let enc = enc_int_literal(digits);
    // 17 > 18 claimed true -- the per-row pruning lie a prover would need to
    // drop a result row (or keep a failing one).
    filter_int_check::<2>(enc, OP_GT, 18, true, digits);
}

#[test(should_fail_with = "operand encoding mismatch")]
fn filter_int_rejects_swapped_operand() {
    // Digits for 99, anchor encoding for 17: the prover cannot satisfy the
    // predicate with a different committed value.
    let enc17 = enc_int_literal([49, 55]);
    filter_int_check::<2>(enc17, OP_GT, 18, true, [57, 57]);
}

#[test(should_fail_with = "not a decimal digit")]
fn filter_int_rejects_non_digit_bytes() {
    let digits: [u8; 2] = [49, 65]; // "1A"
    let enc = enc_int_literal(digits);
    filter_int_check::<2>(enc, OP_GT, 0, true, digits);
}

// The byte below "0". Without the lower limit it would fail later, in `digits[i] - 48`.
#[test(should_fail_with = "not a decimal digit")]
fn filter_int_rejects_the_byte_before_zero() {
    let digits: [u8; 2] = [49, 47]; // "1/"
    let enc = enc_int_literal(digits);
    filter_int_check::<2>(enc, OP_GT, 0, true, digits);
}

#[test]
fn filter_int_holds_the_largest_u64() {
    let digits = "18446744073709551615".as_bytes();
    filter_int_check_blackbox::<20>(
        enc_int_literal(digits),
        OP_EQ,
        18446744073709551615,
        true,
        digits,
    );
}

// One more than the largest u64 would be zero if the sum wrapped around.
#[test(should_fail_with = "attempt to add with overflow")]
fn filter_int_rejects_a_number_beyond_u64() {
    let digits = "18446744073709551616".as_bytes();
    filter_int_check_blackbox::<20>(enc_int_literal(digits), OP_EQ, 0, true, digits);
}

// The pinned result programs compute the encoding in another way.
#[test(should_fail_with = "operand encoding mismatch")]
fn filter_int_in_a_result_rejects_the_digits_of_another_number() {
    filter_int_check_blackbox::<2>(enc_int_literal([50, 52]), OP_EQ, 25, true, [50, 53]);
}

#[test(should_fail_with = "non-canonical leading zero")]
fn filter_int_rejects_leading_zero() {
    let digits: [u8; 2] = [48, 53]; // "05"
    let enc = enc_int_literal(digits);
    filter_int_check::<2>(enc, OP_LT, 18, true, digits);
}

#[test(should_fail_with = "unknown comparison operator")]
fn filter_int_rejects_unknown_op() {
    let digits: [u8; 1] = [53];
    let enc = enc_int_literal(digits);
    filter_int_check::<1>(enc, 6, 1, true, digits);
}

// ---------------------------------------------------------------------------
// filter_f64 -- IEEE semantics via sparq_ieee754.
// ---------------------------------------------------------------------------

global F64_ONE_POINT_FIVE: Field = 0x3FF8000000000000;
global F64_TWO_POINT_FIVE: Field = 0x4004000000000000;
global F64_NAN: Field = 0x7FF8000000000000;
global F64_POS_ZERO: Field = 0x0000000000000000;
global F64_NEG_ZERO: Field = 0x8000000000000000;

#[test]
fn filter_f64_ordered_comparisons() {
    filter_f64_check(F64_ONE_POINT_FIVE, F64_TWO_POINT_FIVE, order::OP_LT, true);
    filter_f64_check(F64_ONE_POINT_FIVE, F64_TWO_POINT_FIVE, order::OP_GE, false);
    filter_f64_check(F64_TWO_POINT_FIVE, F64_ONE_POINT_FIVE, order::OP_GT, true);
    filter_f64_check(F64_ONE_POINT_FIVE, F64_ONE_POINT_FIVE, order::OP_LE, true);
    filter_f64_check(F64_ONE_POINT_FIVE, F64_ONE_POINT_FIVE, order::OP_EQ, true);
}

#[test]
fn filter_f64_ieee_edge_cases() {
    // NaN is unordered against everything, including itself; ne(NaN) = true.
    filter_f64_check(F64_NAN, F64_ONE_POINT_FIVE, order::OP_LT, false);
    filter_f64_check(F64_NAN, F64_ONE_POINT_FIVE, order::OP_GE, false);
    filter_f64_check(F64_NAN, F64_NAN, order::OP_EQ, false);
    filter_f64_check(F64_NAN, F64_NAN, order::OP_NE, true);
    // -0 == +0 despite distinct bit patterns.
    filter_f64_check(F64_NEG_ZERO, F64_POS_ZERO, order::OP_EQ, true);
    filter_f64_check(F64_NEG_ZERO, F64_POS_ZERO, order::OP_LT, false);
}

#[test(should_fail_with = "float filter verdict mismatch")]
fn filter_f64_rejects_lying_verdict() {
    filter_f64_check(F64_TWO_POINT_FIVE, F64_ONE_POINT_FIVE, order::OP_LT, true);
}

#[test(should_fail_with = "unknown comparison operator")]
fn filter_f64_rejects_unknown_op() {
    filter_f64_check(F64_TWO_POINT_FIVE, F64_ONE_POINT_FIVE, 6, true);
}

/// Test-side replica of the operand binding for a whole-number `xsd:double`.
fn enc_double_literal<let D: u32>(digits: [u8; D]) -> Field {
    let suffix: [u8; 43] = "^^<http://www.w3.org/2001/XMLSchema#double>".as_bytes();
    let mut token: [u8; D + 45] = [0; D + 45];
    token[0] = 34;
    for i in 0..D {
        token[i + 1] = digits[i];
    }
    token[D + 1] = 34;
    for i in 0..43 {
        token[D + 2 + i] = suffix[i];
    }
    let digest: [u8; 32] = std::hash::blake3(token);
    let mut hs: Field = 0;
    for i in 1..32 {
        hs = hs * 256 + (digest[i] as Field);
    }
    h2(TYPE_CODE_LITERAL, hs)
}

global F64_24: u64 = 0x4038000000000000;
global F64_25: u64 = 0x4039000000000000;
global F64_25_AND_A_HALF: u64 = 0x4039800000000000;
global F64_999999999999999: u64 = 0x430C6BF52633FFF8;

unconstrained fn double_verdicts<let D: u32>(digits: [u8; D], bound: u64, verdicts: [bool; 6]) {
    let enc = enc_double_literal(digits);
    for op in 0..6 {
        filter_f64_composable_check::<D>(enc, op, bound, verdicts[op], digits);
    }
}

#[test]
fn filter_f64_bound_to_its_literal_every_verdict() {
    // Safety: a test, no proof depends on it.
    unsafe {
        double_verdicts("25".as_bytes(), F64_25_AND_A_HALF, BELOW);
        double_verdicts("25".as_bytes(), F64_25, EQUAL);
        double_verdicts("25".as_bytes(), F64_24, ABOVE);
        // Nothing is ordered against NaN.
        double_verdicts("25".as_bytes(), F64_NAN as u64, [false, false, false, false, false, true]);
        double_verdicts("0".as_bytes(), F64_NEG_ZERO as u64, EQUAL);
        // The longest number, which is still exact.
        double_verdicts("999999999999999".as_bytes(), F64_999999999999999, EQUAL);
    }
}

fn double_with_digits(digits: [u8; 2], op: u32, expected: bool) {
    filter_f64_composable_check::<2>(enc_double_literal(digits), op, F64_POS_ZERO as u64, expected, digits);
}

#[test(should_fail_with = "not a decimal digit")]
fn filter_f64_rejects_the_byte_before_zero() {
    double_with_digits("1/".as_bytes(), OP_GT, true);
}

#[test(should_fail_with = "not a decimal digit")]
fn filter_f64_rejects_the_byte_after_nine() {
    double_with_digits("1:".as_bytes(), OP_GT, true);
}

#[test(should_fail_with = "non-canonical leading zero")]
fn filter_f64_rejects_leading_zero() {
    double_with_digits("05".as_bytes(), OP_GT, true);
}

#[test(should_fail_with = "unknown comparison operator")]
fn filter_f64_bound_to_its_literal_rejects_unknown_op() {
    double_with_digits("25".as_bytes(), 6, true);
}

#[test(should_fail_with = "float filter verdict mismatch")]
fn filter_f64_bound_to_its_literal_rejects_lying_verdict() {
    double_with_digits("25".as_bytes(), OP_GT, false);
}

#[test(should_fail_with = "operand encoding mismatch")]
fn filter_f64_rejects_the_digits_of_another_number() {
    let committed = enc_double_literal("24".as_bytes());
    filter_f64_composable_check::<2>(committed, OP_EQ, F64_25, true, "25".as_bytes());
}

// The number 25 as an integer is another term than 25 as a double.
#[test(should_fail_with = "operand encoding mismatch")]
fn filter_f64_rejects_an_integer_literal() {
    let committed = enc_int_literal("25".as_bytes());
    filter_f64_composable_check::<2>(committed, OP_EQ, F64_25, true, "25".as_bytes());
}

// ---------------------------------------------------------------------------
// [OPUS-4.8] sq-1q9h: filter_signed_int + filter_decimal -- accept + adversarial.
// ---------------------------------------------------------------------------

/// Test-side replica of the SIGNED-integer operand binding (sign + digits ->
/// Enc). The lexical form is '[-]?<digits>'; the token folds in the xsd:integer
/// datatype. The NON-circular anchor is the Rust e2e (the crate computes
/// `operand_enc` via `sparq_zk::encode` and proves against this circuit).
fn enc_signed_int_literal<let MD: u32>(neg: bool, mag_digits: [u8; MD]) -> Field {
    let suffix: [u8; 44] = "^^<http://www.w3.org/2001/XMLSchema#integer>".as_bytes();
    // Two-branch token layout, mirroring the circuit's `assert_literal_binding`
    // (the negative token carries a leading '-', so its length differs by one).
    if neg {
        let mut t: [u8; MD + 47] = [0; MD + 47]; // 1('"') + 1('-') + MD + 1('"') + 44
        t[0] = 34;
        t[1] = 45;
        for i in 0..MD {
            t[i + 2] = mag_digits[i];
        }
        t[MD + 2] = 34;
        for i in 0..44 {
            t[MD + 3 + i] = suffix[i];
        }
        let digest: [u8; 32] = std::hash::blake3(t);
        let mut hs: Field = 0;
        for i in 1..32 {
            hs = hs * 256 + (digest[i] as Field);
        }
        h2(TYPE_CODE_LITERAL, hs)
    } else {
        let mut t: [u8; MD + 46] = [0; MD + 46]; // 1 + MD + 1 + 44
        t[0] = 34;
        for i in 0..MD {
            t[i + 1] = mag_digits[i];
        }
        t[MD + 1] = 34;
        for i in 0..44 {
            t[MD + 2 + i] = suffix[i];
        }
        let digest: [u8; 32] = std::hash::blake3(t);
        let mut hs: Field = 0;
        for i in 1..32 {
            hs = hs * 256 + (digest[i] as Field);
        }
        h2(TYPE_CODE_LITERAL, hs)
    }
}

#[test]
fn filter_signed_int_negative_vs_positive_bound() {
    // value = -42, bound = +1: -42 < 1 so lt true, gt false, eq false, ne true.
    let digits: [u8; 2] = [52, 50]; // "42"
    let enc = enc_signed_int_literal(true, digits);
    filter_signed_int_check::<2>(enc, OP_LT, false, 1, true, true, digits);
    filter_signed_int_check::<2>(enc, OP_GT, false, 1, false, true, digits);
    filter_signed_int_check::<2>(enc, OP_EQ, false, 1, false, true, digits);
    filter_signed_int_check::<2>(enc, OP_NE, false, 1, true, true, digits);
    filter_signed_int_check::<2>(enc, OP_LE, false, 1, true, true, digits);
    filter_signed_int_check::<2>(enc, OP_GE, false, 1, false, true, digits);
}

#[test]
fn filter_signed_int_both_negative_order() {
    // value = -42, bound = -100: among negatives larger magnitude is smaller,
    // so -42 > -100. gt true, lt false, ge true.
    let digits: [u8; 2] = [52, 50]; // "42"
    let enc = enc_signed_int_literal(true, digits);
    filter_signed_int_check::<2>(enc, OP_GT, true, 100, true, true, digits);
    filter_signed_int_check::<2>(enc, OP_LT, true, 100, false, true, digits);
    filter_signed_int_check::<2>(enc, OP_GE, true, 100, true, true, digits);
    // boundary: -42 vs -42 eq.
    filter_signed_int_check::<2>(enc, OP_EQ, true, 42, true, true, digits);
    filter_signed_int_check::<2>(enc, OP_GE, true, 42, true, true, digits);
    filter_signed_int_check::<2>(enc, OP_GT, true, 42, false, true, digits);
}

#[test]
fn filter_signed_int_non_negative_matches_filter_int() {
    // value = +25, bound = +18, gt true -- same semantics as filter_int's path.
    let digits: [u8; 2] = [50, 53]; // "25"
    let enc = enc_signed_int_literal(false, digits);
    filter_signed_int_check::<2>(enc, OP_GT, false, 18, true, false, digits);
    filter_signed_int_check::<2>(enc, OP_LT, false, 18, false, false, digits);
}

#[test(should_fail_with = "filter verdict mismatch")]
fn filter_signed_int_rejects_lying_verdict() {
    // -17 < -18 is FALSE (among negatives -17 > -18); claiming true is the lie.
    let digits: [u8; 2] = [49, 55]; // "17"
    let enc = enc_signed_int_literal(true, digits);
    filter_signed_int_check::<2>(enc, OP_LT, true, 18, true, true, digits);
}

#[test(should_fail_with = "operand encoding mismatch")]
fn filter_signed_int_rejects_sign_swap() {
    // Anchor encoding is for -42; prover tries to pass it off as +42.
    let digits: [u8; 2] = [52, 50]; // "42"
    let enc_neg = enc_signed_int_literal(true, digits);
    filter_signed_int_check::<2>(enc_neg, OP_GT, false, 0, true, false, digits);
}

#[test(should_fail_with = "negative zero is not canonical")]
fn filter_signed_int_rejects_negative_zero() {
    let digits: [u8; 1] = [48]; // "0"
    let enc = enc_signed_int_literal(true, digits);
    filter_signed_int_check::<1>(enc, OP_EQ, false, 0, true, true, digits);
}

#[test(should_fail_with = "non-canonical leading zero")]
fn filter_signed_int_rejects_leading_zero() {
    let digits: [u8; 2] = [48, 53]; // "05"
    let enc = enc_signed_int_literal(true, digits);
    filter_signed_int_check::<2>(enc, OP_LT, false, 0, true, true, digits);
}

/// The six verdicts for a value that is below, equal to or above its bound, in the order
/// of the operator numbers.
global BELOW: [bool; 6] = [true, true, false, false, false, true];
global EQUAL: [bool; 6] = [false, true, false, true, true, false];
global ABOVE: [bool; 6] = [false, false, true, true, false, true];

unconstrained fn signed_int_verdicts<let MD: u32>(
    neg: bool,
    digits: [u8; MD],
    bound_neg: bool,
    bound: u64,
    verdicts: [bool; 6],
) {
    let enc = enc_signed_int_literal(neg, digits);
    for op in 0..6 {
        filter_signed_int_check::<MD>(enc, op, bound_neg, bound, verdicts[op], neg, digits);
    }
}

#[test]
fn filter_signed_int_every_verdict() {
    // Safety: a test, no proof depends on it.
    unsafe {
        let two = "42".as_bytes();
        signed_int_verdicts(false, two, false, 43, BELOW);
        signed_int_verdicts(false, two, false, 42, EQUAL);
        signed_int_verdicts(false, two, false, 41, ABOVE);
        signed_int_verdicts(true, two, true, 41, BELOW);
        signed_int_verdicts(true, two, true, 42, EQUAL);
        signed_int_verdicts(true, two, true, 43, ABOVE);
        // The same digits with another sign.
        signed_int_verdicts(true, two, false, 42, BELOW);
        signed_int_verdicts(false, two, true, 42, ABOVE);
        // A bound of minus zero is zero.
        signed_int_verdicts(false, "0".as_bytes(), true, 0, EQUAL);
        signed_int_verdicts(false, "0".as_bytes(), false, 0, EQUAL);
        // The smallest and the largest digit, and the longest number.
        signed_int_verdicts(false, "90".as_bytes(), false, 90, EQUAL);
        signed_int_verdicts(true, "99999999999999999".as_bytes(), true, 99999999999999998, BELOW);
    }
}

#[test(should_fail_with = "not a decimal digit")]
fn filter_signed_int_rejects_the_byte_before_zero() {
    let digits = "4/".as_bytes();
    let enc = enc_signed_int_literal(false, digits);
    filter_signed_int_check::<2>(enc, OP_GT, false, 0, true, false, digits);
}

#[test(should_fail_with = "not a decimal digit")]
fn filter_signed_int_rejects_the_byte_after_nine() {
    let digits = "4:".as_bytes();
    let enc = enc_signed_int_literal(false, digits);
    filter_signed_int_check::<2>(enc, OP_GT, false, 0, true, false, digits);
}

#[test(should_fail_with = "unknown comparison operator")]
fn filter_signed_int_rejects_unknown_op() {
    let digits = "42".as_bytes();
    let enc = enc_signed_int_literal(false, digits);
    filter_signed_int_check::<2>(enc, 6, false, 1, true, false, digits);
}

/// Test-side replica of the DECIMAL operand binding (sign + int + '.' + frac).
fn enc_decimal_literal<let ID: u32, let FD: u32>(
    neg: bool,
    int_digits: [u8; ID],
    frac_digits: [u8; FD],
) -> Field {
    let suffix: [u8; 44] = "^^<http://www.w3.org/2001/XMLSchema#decimal>".as_bytes();
    if neg {
        // token = '"' + '-' + int + '.' + frac + '"' + suffix
        let mut t: [u8; ID + FD + 48] = [0; ID + FD + 48]; // 1+1+ID+1+FD+1+44
        t[0] = 34;
        t[1] = 45;
        for i in 0..ID {
            t[i + 2] = int_digits[i];
        }
        t[ID + 2] = 46; // '.'
        for i in 0..FD {
            t[ID + 3 + i] = frac_digits[i];
        }
        t[ID + FD + 3] = 34;
        for i in 0..44 {
            t[ID + FD + 4 + i] = suffix[i];
        }
        let digest: [u8; 32] = std::hash::blake3(t);
        let mut hs: Field = 0;
        for i in 1..32 {
            hs = hs * 256 + (digest[i] as Field);
        }
        h2(TYPE_CODE_LITERAL, hs)
    } else {
        // token = '"' + int + '.' + frac + '"' + suffix
        let mut t: [u8; ID + FD + 47] = [0; ID + FD + 47]; // 1+ID+1+FD+1+44
        t[0] = 34;
        for i in 0..ID {
            t[i + 1] = int_digits[i];
        }
        t[ID + 1] = 46; // '.'
        for i in 0..FD {
            t[ID + 2 + i] = frac_digits[i];
        }
        t[ID + FD + 2] = 34;
        for i in 0..44 {
            t[ID + FD + 3 + i] = suffix[i];
        }
        let digest: [u8; 32] = std::hash::blake3(t);
        let mut hs: Field = 0;
        for i in 1..32 {
            hs = hs * 256 + (digest[i] as Field);
        }
        h2(TYPE_CODE_LITERAL, hs)
    }
}

#[test]
fn filter_decimal_positive_fraction_compare() {
    // value = 123.45 (scaled 12345 at FD=2). bound = 123.40 (scaled 12340).
    // 123.45 > 123.40: gt true, lt false, eq false.
    let int_d: [u8; 3] = [49, 50, 51]; // "123"
    let frac_d: [u8; 2] = [52, 53]; // "45"
    let enc = enc_decimal_literal(false, int_d, frac_d);
    filter_decimal_check::<3, 2>(enc, OP_GT, false, 12340, true, false, int_d, frac_d);
    filter_decimal_check::<3, 2>(enc, OP_LT, false, 12340, false, false, int_d, frac_d);
    filter_decimal_check::<3, 2>(enc, OP_EQ, false, 12345, true, false, int_d, frac_d);
    filter_decimal_check::<3, 2>(enc, OP_GE, false, 12345, true, false, int_d, frac_d);
}

#[test]
fn filter_decimal_negative_fraction_order() {
    // value = -0.50 (scaled 50, neg). bound = -0.10 (scaled 10, neg).
    // among negatives larger magnitude is smaller, so -0.50 < -0.10: lt true.
    let int_d: [u8; 1] = [48]; // "0"
    let frac_d: [u8; 2] = [53, 48]; // "50"
    let enc = enc_decimal_literal(true, int_d, frac_d);
    filter_decimal_check::<1, 2>(enc, OP_LT, true, 10, true, true, int_d, frac_d);
    filter_decimal_check::<1, 2>(enc, OP_GT, true, 10, false, true, int_d, frac_d);
    // -0.50 vs +0.10: negative < non-negative.
    filter_decimal_check::<1, 2>(enc, OP_LT, false, 10, true, true, int_d, frac_d);
}

#[test]
fn filter_decimal_trailing_zero_is_canonical() {
    // "3.0" is a canonical xsd:decimal (trailing fraction zero allowed).
    let int_d: [u8; 1] = [51]; // "3"
    let frac_d: [u8; 1] = [48]; // "0"
    let enc = enc_decimal_literal(false, int_d, frac_d);
    // 3.0 == 3.0 (scaled 30 at FD=1).
    filter_decimal_check::<1, 1>(enc, OP_EQ, false, 30, true, false, int_d, frac_d);
}

#[test(should_fail_with = "filter verdict mismatch")]
fn filter_decimal_rejects_lying_verdict() {
    // 1.50 < 1.40 is FALSE; claiming true is the per-row pruning lie.
    let int_d: [u8; 1] = [49]; // "1"
    let frac_d: [u8; 2] = [53, 48]; // "50"
    let enc = enc_decimal_literal(false, int_d, frac_d);
    filter_decimal_check::<1, 2>(enc, OP_LT, false, 140, true, false, int_d, frac_d);
}

#[test(should_fail_with = "operand encoding mismatch")]
fn filter_decimal_rejects_swapped_fraction() {
    // Anchor encoding is for 1.50; prover witnesses 1.59 digits.
    let enc_150 = enc_decimal_literal(false, [49], [53, 48]); // "1.50"
    filter_decimal_check::<1, 2>(enc_150, OP_GT, false, 0, true, false, [49], [53, 57]);
}

// The same with a minus sign, whose token is one byte longer.
#[test(should_fail_with = "operand encoding mismatch")]
fn filter_decimal_rejects_swapped_negative_fraction() {
    let enc = enc_decimal_literal(true, [49], [53, 48]); // "-1.50"
    filter_decimal_check::<1, 2>(enc, OP_LT, false, 0, true, true, [49], [53, 57]);
}

#[test(should_fail_with = "negative zero is not canonical")]
fn filter_decimal_rejects_negative_zero() {
    // "-0.00" has zero magnitude -- not canonical.
    let int_d: [u8; 1] = [48]; // "0"
    let frac_d: [u8; 2] = [48, 48]; // "00"
    let enc = enc_decimal_literal(true, int_d, frac_d);
    filter_decimal_check::<1, 2>(enc, OP_EQ, false, 0, true, true, int_d, frac_d);
}

unconstrained fn decimal_verdicts<let ID: u32, let FD: u32>(
    neg: bool,
    int_digits: [u8; ID],
    frac_digits: [u8; FD],
    bound_neg: bool,
    bound_scaled: u64,
    verdicts: [bool; 6],
) {
    let enc = enc_decimal_literal(neg, int_digits, frac_digits);
    for op in 0..6 {
        filter_decimal_check::<ID, FD>(
            enc,
            op,
            bound_neg,
            bound_scaled,
            verdicts[op],
            neg,
            int_digits,
            frac_digits,
        );
    }
}

#[test]
fn filter_decimal_every_verdict() {
    // Safety: a test, no proof depends on it.
    unsafe {
        let (int, frac) = ("19".as_bytes(), "90".as_bytes());
        decimal_verdicts(false, int, frac, false, 1991, BELOW);
        decimal_verdicts(false, int, frac, false, 1990, EQUAL);
        decimal_verdicts(false, int, frac, false, 1989, ABOVE);
        decimal_verdicts(true, int, frac, true, 1989, BELOW);
        decimal_verdicts(true, int, frac, true, 1990, EQUAL);
        decimal_verdicts(true, int, frac, true, 1991, ABOVE);
        decimal_verdicts(true, int, frac, false, 1990, BELOW);
        decimal_verdicts(false, int, frac, true, 1990, ABOVE);
        // A bound of minus zero is zero.
        decimal_verdicts(false, "0".as_bytes(), "00".as_bytes(), true, 0, EQUAL);
        // The longest number.
        decimal_verdicts(
            false,
            "99999999".as_bytes(),
            "99999999".as_bytes(),
            false,
            9999999999999998,
            ABOVE,
        );
    }
}

fn decimal_with_digits(int_digits: [u8; 2], frac_digits: [u8; 2], op: u32) {
    let enc = enc_decimal_literal(false, int_digits, frac_digits);
    filter_decimal_check::<2, 2>(enc, op, false, 1, true, false, int_digits, frac_digits);
}

#[test(should_fail_with = "not a decimal digit")]
fn filter_decimal_rejects_the_byte_before_zero_in_the_integer_part() {
    decimal_with_digits("1/".as_bytes(), "50".as_bytes(), OP_GT);
}

#[test(should_fail_with = "not a decimal digit")]
fn filter_decimal_rejects_the_byte_after_nine_in_the_integer_part() {
    decimal_with_digits("1:".as_bytes(), "50".as_bytes(), OP_GT);
}

#[test(should_fail_with = "not a decimal digit")]
fn filter_decimal_rejects_the_byte_before_zero_in_the_fraction() {
    decimal_with_digits("15".as_bytes(), "5/".as_bytes(), OP_GT);
}

#[test(should_fail_with = "not a decimal digit")]
fn filter_decimal_rejects_the_byte_after_nine_in_the_fraction() {
    decimal_with_digits("15".as_bytes(), "5:".as_bytes(), OP_GT);
}

#[test(should_fail_with = "non-canonical leading zero")]
fn filter_decimal_rejects_leading_zero() {
    decimal_with_digits("05".as_bytes(), "50".as_bytes(), OP_GT);
}

#[test(should_fail_with = "unknown comparison operator")]
fn filter_decimal_rejects_unknown_op() {
    decimal_with_digits("15".as_bytes(), "50".as_bytes(), 6);
}

// ---------------------------------------------------------------------------
// revoke -- hidden-index status-list inclusion + bit-unset (sq-3e5 / sq-h2v).
// ---------------------------------------------------------------------------
//
// A depth-2 tree over 4 leaves built BY HAND with the same `h2` the Rust root
// builder uses. Leaves are the status bits (0 = active, 1 = revoked):
//   leaf0=0  leaf1=1  leaf2=0  leaf3=0
//   n01 = h2(leaf0, leaf1)   n23 = h2(leaf2, leaf3)
//   root = h2(n01, n23)
// The proof for an active index reveals neither the index nor the bits; the
// witness here just exercises the relation in-circuit.

// Authentication path for index 0 (an UNSET leaf): bottom-up siblings are
// [leaf1, n23]; directions are LSB-first bits of 0 = [0,0] (left, left).
#[test]
fn revoke_unset_index0_active_accepts() {
    let leaf0: Field = 0;
    let leaf1: Field = 1;
    let n23 = h2(0, 0); // h2(leaf2=0, leaf3=0)
    let root = h2(h2(leaf0, leaf1), n23);
    revoke_unset_check::<2>(root, 0, leaf0, [leaf1, n23]);
}

// Index 2 (also UNSET): directions = bits of 2 = [0,1]; siblings = [leaf3, n01].
#[test]
fn revoke_unset_index2_active_accepts() {
    let n01 = h2(0, 1); // h2(leaf0=0, leaf1=1)
    let leaf2: Field = 0;
    let leaf3: Field = 0;
    let root = h2(n01, h2(leaf2, leaf3));
    revoke_unset_check::<2>(root, 2, leaf2, [leaf3, n01]);
}

// A REVOKED leaf (bit==1, index 1) must be REJECTED: the bit-unset assertion
// fails. The holder of a revoked credential cannot produce a proof.
#[test(should_fail_with = "credential is revoked: status bit is set")]
fn revoke_set_bit_rejected() {
    let leaf0: Field = 0;
    let leaf1: Field = 1;
    let n23 = h2(0, 0);
    let root = h2(h2(leaf0, leaf1), n23);
    // index 1, bit 1 (revoked): path siblings bottom-up = [leaf0, n23],
    // directions = bits of 1 = [1,0].
    revoke_unset_check::<2>(root, 1, leaf1, [leaf0, n23]);
}

// A leaf whose authentication path does NOT recompute the committed root is
// rejected (a forged inclusion / wrong sibling).
#[test(should_fail_with = "merkle inclusion does not recompute the committed root")]
fn revoke_wrong_path_rejected() {
    let leaf0: Field = 0;
    let leaf1: Field = 1;
    let n23 = h2(0, 0);
    let root = h2(h2(leaf0, leaf1), n23);
    // Correct directions for index 0, but a WRONG sibling at level 0 (99 not
    // leaf1) so the fold misses the root.
    revoke_unset_check::<2>(root, 0, leaf0, [99, n23]);
}

// The index IS the path direction (directions are decomposed FROM `index`
// in-circuit, not a separate witness). So claiming index 2 (directions [0,1])
// while supplying index-0's authentication path ([leaf1, n23]) folds along the
// WRONG side at level 1 and cannot recompute the root -- rejected. A prover
// therefore cannot reuse another (unset) leaf's path under a different claimed
// index: changing the index changes the fold directions, breaking inclusion.
#[test(should_fail_with = "merkle inclusion does not recompute the committed root")]
fn revoke_index_path_mismatch_rejected() {
    let leaf0: Field = 0;
    let leaf1: Field = 1;
    let n23 = h2(0, 0);
    let root = h2(h2(leaf0, leaf1), n23);
    revoke_unset_check::<2>(root, 2, leaf0, [leaf1, n23]);
}

// `index` is range-bound to `2^D` by the in-circuit bit-decomposition: an index
// >= 2^D has a nonzero bit beyond position D, which `to_le_bits::<D>` constrains
// to zero, so the witness is unsatisfiable. (D=2 here => valid indices 0..=3;
// index 4 = 0b100 overflows.) This pins the in-range guarantee the tree needs.
#[test(should_fail)]
fn revoke_out_of_range_index_rejected() {
    let leaf0: Field = 0;
    let leaf1: Field = 1;
    let n23 = h2(0, 0);
    let root = h2(h2(leaf0, leaf1), n23);
    revoke_unset_check::<2>(root, 4, leaf0, [leaf1, n23]);
}

// [OPUS-4.8] sq-ayv: the committed variant binds a hiding index commitment to the
// SAME private index proven unset. ACCEPT: index 0 active, with the CORRECT
// commitment h3(DOMAIN, index, blinding) supplied as the public input.
#[test]
fn revoke_committed_active_with_correct_commitment_accepts() {
    let leaf0: Field = 0;
    let leaf1: Field = 1;
    let n23 = h2(0, 0);
    let root = h2(h2(leaf0, leaf1), n23);
    let index: Field = 0;
    let blinding: Field = 0xb1; // the holder's hiding randomness
    let index_commitment = h3(SIG_DOMAIN_STATUS_IDX_COMMIT, index, blinding);
    revoke_unset_check_committed::<2>(root, index_commitment, index, leaf0, blinding, [leaf1, n23]);
}

// REJECT: the public index commitment does NOT bind the proven-unset index (it
// was computed for a DIFFERENT index 2). A holder cannot sign over a commitment
// to its revoked index and prove bit-unset for some other index -- the in-circuit
// recompute from the proof's own `index` (0) differs from the supplied commitment.
#[test(should_fail_with = "index commitment does not bind the proven-unset index")]
fn revoke_committed_wrong_index_commitment_rejected() {
    let leaf0: Field = 0;
    let leaf1: Field = 1;
    let n23 = h2(0, 0);
    let root = h2(h2(leaf0, leaf1), n23);
    let blinding: Field = 0xb1;
    // Commitment for index 2, but the proof proves index 0 active.
    let wrong_commitment = h3(SIG_DOMAIN_STATUS_IDX_COMMIT, 2, blinding);
    revoke_unset_check_committed::<2>(root, wrong_commitment, 0, leaf0, blinding, [leaf1, n23]);
}

// FORGE: the issuer signed index 1, whose bit is set, and the prover says that it is not.
#[test(should_fail_with = "merkle inclusion does not recompute the committed root")]
fn revoke_committed_revoked_index_rejected() {
    let n23 = h2(0, 0);
    let root = h2(h2(0, 1), n23);
    let commitment = h3(SIG_DOMAIN_STATUS_IDX_COMMIT, 1, 0xb1);
    revoke_unset_check_committed::<2>(root, commitment, 1, 0, 0xb1, [0, n23]);
}

// The fully hidden revocation check. The relying party accepts one status list, `REV_LIST`
// in version 7, whose bits are those of the tests above. It is leaf 1 of the accepted set.
// The issuer signed a commitment to `REV_LIST` in version `signed_version`. The prover claims
// index 0 of `status_list_root` in version `version`.
global REV_LIST: Field = 0x1157;
global REV_REF_BLINDING: Field = 0xb2;

fn revoke_hidden_ref(
    signed_version: Field,
    version: Field,
    min_version: Field,
    status_list_root: Field,
    siblings: [Field; 2],
) {
    let accepted = h4(
        SIG_DOMAIN_ACCEPTED_STATUS_LEAF,
        REV_LIST,
        7,
        h2(h2(0, 1), h2(0, 0)),
    );
    let accepted_set_root = h2(h2(11, accepted), 22);
    revoke_hidden_ref_check::<2, 2>(
        h4(
            SIG_DOMAIN_STATUS_REF_COMMITMENT,
            REV_LIST,
            signed_version,
            REV_REF_BLINDING,
        ),
        h3(SIG_DOMAIN_STATUS_IDX_COMMIT, 0, 0xb1),
        accepted_set_root,
        min_version,
        REV_LIST,
        version,
        REV_REF_BLINDING,
        status_list_root,
        1,
        [11, 22],
        0,
        0,
        0xb1,
        siblings,
    );
}

#[test]
fn revoke_hidden_ref_accepts_a_listed_version_from_the_floor_on() {
    let root = h2(h2(0, 1), h2(0, 0));
    revoke_hidden_ref(7, 7, 7, root, [1, h2(0, 0)]);
    revoke_hidden_ref(7, 7, 3, root, [1, h2(0, 0)]);
}

#[test(should_fail_with = "status-list version is older than the policy floor")]
fn revoke_hidden_ref_rejects_an_old_version() {
    revoke_hidden_ref(7, 7, 8, h2(h2(0, 1), h2(0, 0)), [1, h2(0, 0)]);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn revoke_hidden_ref_rejects_a_version_of_65_bits() {
    let version = 0x10000000000000000;
    revoke_hidden_ref(version, version, 7, h2(h2(0, 1), h2(0, 0)), [1, h2(0, 0)]);
}

// Every version would be newer than this one.
#[test(should_fail_with = "number out of range, or digits of another number")]
fn revoke_hidden_ref_rejects_a_negative_floor() {
    revoke_hidden_ref(7, 7, -1, h2(h2(0, 1), h2(0, 0)), [1, h2(0, 0)]);
}

// FORGE: another version than the one that the issuer signed.
#[test(should_fail_with = "reference commitment does not open to the proven (list, version)")]
fn revoke_hidden_ref_rejects_a_version_that_nobody_signed() {
    revoke_hidden_ref(6, 7, 7, h2(h2(0, 1), h2(0, 0)), [1, h2(0, 0)]);
}

// FORGE: a status list of the prover, in which no bit is set.
#[test(should_fail_with = "(list, version, root) is not a member of the accepted set")]
fn revoke_hidden_ref_rejects_a_list_that_nobody_accepted() {
    revoke_hidden_ref(7, 7, 7, h2(h2(0, 0), h2(0, 0)), [0, h2(0, 0)]);
}

// FORGE: the accepted list, and a path that is not in it.
#[test(should_fail_with = "merkle inclusion does not recompute the committed root")]
fn revoke_hidden_ref_rejects_a_bit_that_the_list_does_not_have() {
    revoke_hidden_ref(7, 7, 7, h2(h2(0, 1), h2(0, 0)), [0, h2(0, 0)]);
}

// ---------------------------------------------------------------------------
// [OPUS-4.8] sq-z9l: in-circuit Schnorr-over-Baby-JubJub + hidden-key set
// membership. Vectors generated by `sparq_zk_compose::issuer` from a REAL
// signature (sig.rs Schnorr-over-Baby-JubJub) over commitment_message(0xc0ffee):
// a key set K = {seed100, seed101, seed102, seed103} committed as a depth-2
// Poseidon2 Merkle tree; the signer is seed102 at index 2; the membership path
// is [leaf(seed103), h2(leaf100, leaf101)]. The out-of-set vectors are a REAL
// signature by seed200 (a key NOT in K).
// ---------------------------------------------------------------------------

use crate::issuer::{
    assert_in_prime_order_subgroup, assert_lt_l, assert_on_curve, hidden_issuer_attestation,
    key_set_membership, Point, reduction_range_bind, schnorr_verify,
};

// In-set signer (seed102, index 2 in K).
global IV_M: Field = 0x18bca25b3980838a520d97b3d360b9d88fa497367d04d73db872ad86f05b9bab;
global IV_PK_X: Field = 0x2f55331c1d80c2398a6ca962b853ac337350e2ff4c17f1842024337ed07190c2;
global IV_PK_Y: Field = 0x10427ec74fc160b890be66dbc372aa61108183ddd27765186f476ff50044ddbe;
global IV_R_X: Field = 0x240647481be38e09b1e68097f680a049cd9000fd25da4ab17ecee8e1b0901ef9;
global IV_R_Y: Field = 0x0d0dc60835d519ccb1ea434908c96f409ce46a9df1ee570775439c7be7166b1a;
global IV_S: Field = 0x0371b558bbb53d69bb2cd844e813d01aff66e444a9aa8b3bbce206213276c7d1;
global IV_E: Field = 0x028528f1d34f843c12e5a7394de73ea7dd1e15d2c841114d52ed3d23a86c9760;
global IV_E_K: Field = 0x0000000000000000000000000000000000000000000000000000000000000003;
global IV_ROOT: Field = 0x104b3a86e296bb7a523bf0b8319dc05f2714a1ad5e4e805a65d7f78b40690b87;
global IV_SIB0: Field = 0x1e04339eeca97bcd93a8a4d853e159d48e7639c64e98dea5bd85fe52ae1bc75c;
global IV_SIB1: Field = 0x0476a552751e04b2d3eaf2726e9192f83da0ec60b186b1b0a85def79400d12e9;
global IV_IDX: Field = 2;

// Out-of-set signer (seed200, NOT in K).
global OV_PK_X: Field = 0x200dfe61440979d4e8b0827802a9ea8940fe2189c385b838f8305684ce5a56e8;
global OV_PK_Y: Field = 0x032de7d8b3f3f23488bd0819b6949e13456dc9a9d315cd7bfa7b87b7666ea421;
global OV_R_X: Field = 0x07fafb2d1553cc777b04eb9ed32b51d360a2ea02c2663a05b2e95c5d2b866600;
global OV_R_Y: Field = 0x24b9c4a554267ee5b4d5631d816eb1b022a101daccb32228d307cc75dbe1d1aa;
global OV_S: Field = 0x060040d301f61065d8bfcce98a1847a28ee8a57978be00f63b3c65af39e85673;
global OV_E: Field = 0x00216946ce445d7b02ac66fcd1c5f8a0f93d3950929ba2abb2e0bd4e8cacba00;
global OV_E_K: Field = 0x0000000000000000000000000000000000000000000000000000000000000003;

fn in_set_pk() -> Point {
    Point { x: IV_PK_X, y: IV_PK_Y }
}
fn in_set_r() -> Point {
    Point { x: IV_R_X, y: IV_R_Y }
}

// (1) ACCEPT: a valid signature by an IN-SET issuer verifies end-to-end, and the
// issuer key is NOT among the public inputs (m, key_set_root only). The full
// relation: Schnorr verify + key-set membership.
#[test]
fn hidden_issuer_in_set_signature_verifies() {
    hidden_issuer_attestation::<2>(
        IV_M,
        IV_ROOT,
        in_set_pk(),
        in_set_r(),
        IV_S,
        IV_E,
        IV_E_K,
        IV_IDX,
        [IV_SIB0, IV_SIB1],
    );
}

// (1b) The Schnorr gadget alone verifies the real signature (isolates the
// curve-arithmetic + challenge-binding from the membership fold).
#[test]
fn hidden_issuer_schnorr_equation_holds() {
    schnorr_verify(in_set_pk(), in_set_r(), IV_S, IV_E, IV_E_K, IV_M);
}

// (1c) The membership gadget alone: the in-set key folds to the public root.
#[test]
fn hidden_issuer_membership_holds() {
    key_set_membership::<2>(in_set_pk(), IV_ROOT, IV_IDX, [IV_SIB0, IV_SIB1]);
}

// (2) REJECT out-of-set key: a REAL signature by an out-of-set issuer (seed200)
// is a valid signature (the schnorr gadget would accept it) but the key is NOT a
// member of K, so the membership fold cannot recompute the public root.
#[test(should_fail_with = "issuer key is not a member of the committed key set")]
fn hidden_issuer_out_of_set_key_rejected() {
    // The out-of-set key's own valid signature, but folded against K's root with
    // the in-set member's path (the only path the prover could try to present).
    hidden_issuer_attestation::<2>(
        IV_M,
        IV_ROOT,
        Point { x: OV_PK_X, y: OV_PK_Y },
        Point { x: OV_R_X, y: OV_R_Y },
        OV_S,
        OV_E,
        OV_E_K,
        IV_IDX,
        [IV_SIB0, IV_SIB1],
    );
}

// REJECT a message that nobody signed, although the key is a member of K.
#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn hidden_issuer_unsigned_message_rejected() {
    hidden_issuer_attestation::<2>(
        IV_M + 1,
        IV_ROOT,
        in_set_pk(),
        in_set_r(),
        IV_S,
        IV_E,
        IV_E_K,
        IV_IDX,
        [IV_SIB0, IV_SIB1],
    );
}

// (2b) The out-of-set signature is itself VALID (Schnorr equation holds) -- so
// the rejection in (2) is purely the membership gate, not a bad signature. This
// is the analogue of sig.rs's "a real sig by an untrusted key" forge.
#[test]
fn hidden_issuer_out_of_set_signature_is_itself_valid() {
    schnorr_verify(
        Point { x: OV_PK_X, y: OV_PK_Y },
        Point { x: OV_R_X, y: OV_R_Y },
        OV_S,
        OV_E,
        OV_E_K,
        IV_M,
    );
}

// (3) REJECT forged/invalid signature: tampering the signature scalar s breaks
// the verification equation s*G == R + e*pk.
#[test(should_fail_with = "schnorr verification equation failed")]
fn hidden_issuer_tampered_s_rejected() {
    schnorr_verify(in_set_pk(), in_set_r(), IV_S + 1, IV_E, IV_E_K, IV_M);
}

// (3b) REJECT a forged challenge: substituting a different e (not e_base mod L)
// breaks the reduction binding e_base == e + e_k*L.
#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn hidden_issuer_forged_challenge_rejected() {
    schnorr_verify(in_set_pk(), in_set_r(), IV_S, IV_E + 1, IV_E_K, IV_M);
}

// (3c) REJECT a wrong message: a signature over IV_M must not verify against a
// different message (the challenge recomputed over m' diverges, so the bound e
// no longer matches the equation). This is the truncated-commitment / message-
// swap shape from sig.rs::wrong_message_rejected.
#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn hidden_issuer_wrong_message_rejected() {
    schnorr_verify(in_set_pk(), in_set_r(), IV_S, IV_E, IV_E_K, IV_M + 1);
}

// (4) REJECT identity issuer key (universal-forgery guard, sig.rs codex #3).
#[test(should_fail_with = "identity issuer key rejected")]
fn hidden_issuer_identity_key_rejected() {
    // The neutral point (0, 1). s*G == R is satisfiable for any (R = s*G), so the
    // gadget must reject it before the equation can be gamed.
    schnorr_verify(Point { x: 0, y: 1 }, in_set_r(), IV_S, IV_E, IV_E_K, IV_M);
}

// (5) REJECT off-curve key: an off-curve pk (a forger's twist / arbitrary point,
// NOT on the curve) is rejected by the on-curve guard before the equation. (A
// low-order/torsion point IS on the curve; that is a SEPARATE guard -- see (6).)
#[test(should_fail_with = "point is not on Baby-JubJub")]
fn hidden_issuer_off_curve_key_rejected() {
    // (1, 1) is not on Baby-JubJub (1 + 1 != 1 + d).
    schnorr_verify(Point { x: 1, y: 1 }, in_set_r(), IV_S, IV_E, IV_E_K, IV_M);
}

// [OPUS-4.8] sq-l15mi (audit H-1): the TORSION / small-subgroup key forgery guard.
// Baby-JubJub has cofactor 8, so `(0, -1)` (= (0, q_base - 1)) is an order-2 point
// that is ON the curve and is NOT the identity. Before this fix `schnorr_verify`
// accepted it (on-curve + non-identity), and a prover with NO secret key could forge
// a satisfying `(R, s)` for such a torsion key. The prime-order-subgroup guard
// `[L]*pk == O` now rejects it.

// (6a) NON-VACUITY witness: the order-2 torsion point `(0, -1)` PASSES the two
// pre-existing guards (on-curve, and not the identity `(0, 1)`), so ONLY the new
// prime-order-subgroup guard can catch it. If this ever fails, the torsion vector
// below is no longer a valid "slips past the old guards" witness.
#[test]
fn torsion_key_passes_on_curve_and_non_identity_guards() {
    let torsion = Point { x: 0, y: -1 };
    assert_on_curve(torsion); // on the curve (0 + 1 == 1 + 0)
    assert(!((torsion.x == 0) & (torsion.y == 1)), "torsion (0,-1) is not the identity");
}

// (6b) The new guard ACCEPTS a genuine prime-order (order-L) key -- non-vacuity in
// the accept direction: it does not reject legitimate issuer keys (`in_set_pk` is a
// real `sk*G`, so it lies in the order-L subgroup and `[L]*pk == O`).
#[test]
fn prime_order_guard_accepts_valid_issuer_key() {
    assert_in_prime_order_subgroup(in_set_pk());
    assert_in_prime_order_subgroup(in_set_r()); // honest R = k*G is in-subgroup too
}

// (6c) The new guard in ISOLATION REJECTS the order-2 torsion point `(0, -1)`.
#[test(should_fail_with = "not in prime-order subgroup")]
fn prime_order_guard_rejects_order2_torsion() {
    assert_in_prime_order_subgroup(Point { x: 0, y: -1 });
}

// (6d) FORGE REJECTION end-to-end: `schnorr_verify` rejects the torsion issuer key
// at the prime-order-subgroup guard. Message-matched (noir-testing convention) so
// this pins the NEW clause: before the fix this input flowed past to the equation
// and failed with "schnorr verification equation failed" (a DIFFERENT message), so
// the message match makes this test non-vacuous w.r.t. the fix.
#[test(should_fail_with = "not in prime-order subgroup")]
fn hidden_issuer_torsion_key_rejected() {
    schnorr_verify(Point { x: 0, y: -1 }, in_set_r(), IV_S, IV_E, IV_E_K, IV_M);
}

// [OPUS-4.8] sq-ru0yx (internal re-audit finding M-1): the challenge-reduction
// NO-WRAP regression suite. The bare reduction identity `e + e_k*L == e_base` plus
// `e < L` and `e_k < 8` does NOT uniquely pin `e = e_base mod L`: for `e_k == 7`
// the FIELD identity also accepts the wrap alternative `e' in [q_base-7L, L)`. The
// fix (`reduction_range_bind` step 4) forbids that window. These exercise the
// range-bind in isolation with explicit `(e, e_k)` (a genuine Poseidon2 preimage
// with tiny `e_base`, the only `e_base` for which the wrap window is reachable, is
// infeasible to grind; so the regression pins the constraint directly).

// The reduction constants this test wires (mirrors `issuer.nr`):
//   L     = BJJ_L                  (scalar-field order, ~2^251)
//   TOP   = q_base - 7*L           (REDUCTION_TOP_BOUND, the e_k==7 no-wrap bound)
global RW_L_MINUS_1: Field =
    0x060c89ce5c263405370a08b6d0302b0bab3eedb83920ee0a677297dc392126f0; // L - 1
global RW_TOP: Field =
    0x060c89ce5c263405370a08b6d0302b0b797b683ee9d2ee486fbfce8e6017ef6a; // q_base - 7*L
global RW_TOP_MINUS_1: Field =
    0x060c89ce5c263405370a08b6d0302b0b797b683ee9d2ee486fbfce8e6017ef69; // (q_base - 7*L) - 1

// (M-1a) ACCEPT: for `e_k < 7` the full `[0, L)` range is honest (bound == L), so
// the largest canonical scalar `e = L - 1` passes the range bind.
#[test]
fn reduction_no_wrap_accepts_max_e_for_low_quotient() {
    reduction_range_bind(RW_L_MINUS_1, 6);
}

// (M-1b) ACCEPT: for `e_k == 7` the honest window is `[0, q_base - 7L)`, so
// `e = (q_base - 7L) - 1` (the largest honest value) passes -- the fix does NOT
// reject any honest witness.
#[test]
fn reduction_no_wrap_accepts_top_boundary_honest_e() {
    reduction_range_bind(RW_TOP_MINUS_1, 7);
}

// (M-1c) REJECT (the forge this fix closes): for `e_k == 7`, the FIRST value of the
// previously-admitted wrap window `e = q_base - 7L` is now rejected by the no-wrap
// upper bound. Without the fix this `e` satisfied `e < L` and (for the matching
// small `e_base`) the bare identity, forging a second valid challenge scalar.
#[test(should_fail_with = "call to assert_max_bit_size")]
fn reduction_no_wrap_rejects_wrap_window_e_at_top_quotient() {
    reduction_range_bind(RW_TOP, 7);
}

// (M-1d) REJECT: the very top of the old wrap window, `e = L - 1`, with `e_k == 7`
// is also excluded by the no-wrap bound (it is `>= q_base - 7L`).
#[test(should_fail_with = "call to assert_max_bit_size")]
fn reduction_no_wrap_rejects_max_e_at_top_quotient() {
    reduction_range_bind(RW_L_MINUS_1, 7);
}

/// The group order: the smallest number that is no canonical scalar.
global GROUP_ORDER: Field = RW_L_MINUS_1 + 1;

#[test]
fn reduction_accepts_the_largest_scalar() {
    assert_lt_l(RW_L_MINUS_1);
    assert_lt_l(0);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn reduction_rejects_the_group_order_as_scalar() {
    assert_lt_l(GROUP_ORDER);
}

// Minus one is below the order as a difference, but not as a number.
#[test(should_fail_with = "call to assert_max_bit_size")]
fn reduction_rejects_a_negative_scalar() {
    assert_lt_l(-1);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn reduction_rejects_an_eighth_quotient() {
    reduction_range_bind(0, 8);
}

// The same challenge, not reduced: one order more in `e`, one less in the quotient.
#[test(should_fail_with = "call to assert_max_bit_size")]
fn hidden_issuer_unreduced_challenge_rejected() {
    schnorr_verify(
        Point { x: OV_PK_X, y: OV_PK_Y },
        Point { x: OV_R_X, y: OV_R_Y },
        OV_S,
        OV_E + GROUP_ORDER,
        OV_E_K - 1,
        IV_M,
    );
}

// A second signature from the first without the secret key: `s` plus the group order.
#[test(should_fail_with = "call to assert_max_bit_size")]
fn hidden_issuer_unreduced_s_rejected() {
    schnorr_verify(in_set_pk(), in_set_r(), IV_S + GROUP_ORDER, IV_E, IV_E_K, IV_M);
}

// Minus `s` gives the same point with x negated. Both coordinates count.
#[test(should_fail_with = "schnorr verification equation failed")]
fn hidden_issuer_negated_s_rejected() {
    schnorr_verify(in_set_pk(), in_set_r(), GROUP_ORDER - IV_S, IV_E, IV_E_K, IV_M);
}

#[test(should_fail_with = "point is not on Baby-JubJub")]
fn hidden_issuer_off_curve_r_rejected() {
    schnorr_verify(in_set_pk(), Point { x: 1, y: 1 }, IV_S, IV_E, IV_E_K, IV_M);
}

// `R` plus the point of order two is `R` with both coordinates negated.
#[test(should_fail_with = "not in prime-order subgroup")]
fn hidden_issuer_torsion_in_r_rejected() {
    schnorr_verify(in_set_pk(), Point { x: -IV_R_X, y: -IV_R_Y }, IV_S, IV_E, IV_E_K, IV_M);
}

// [OPUS-4.8] sq-ayv: pin the index-commitment cross-vector so the Rust
// `status_index_commitment` and this in-circuit `h3(DOMAIN, index, blinding)`
// stay bit-identical (the cross-binding rests on them computing the same value).
#[test]
fn revoke_idx_commit_cross_vector() {
    assert_eq(
        h3(SIG_DOMAIN_STATUS_IDX_COMMIT, 0, 0xb1),
        0x204fe7eb53d68b4f2c7b981619ed4fbd5f3b99879e0f387761bf489a21456118,
    );
}

// ---------------------------------------------------------------------------
// [OPUS-4.8] sq-xqfg (HolderPoP T5): in-circuit holder Proof-of-Possession (B2).
// Vectors generated by `sparq_zk_compose::holder` (via
// `sparq_zk::sig::in_circuit_holder_witness`) from a REAL holder key:
//   - HSK_* / HPK_* / HDIG: the holder secret + public key + holder_key_digest for
//     the seed-102 key (the SAME key as the IV_PK_* hidden-issuer vectors above, so
//     HPK_X/HPK_Y == IV_PK_X/IV_PK_Y -- cross-confirming the host witness).
//   - HPK2_* / HDIG2: a DIFFERENT holder key (seed 200, the OV_PK_* key), used to
//     show the digest is key-specific (the binding A cannot reuse with its own key).
// The digest is `holder_key_digest(hpk) = Poseidon2([ZKSIG_HK, hpk.x, hpk.y])` --
// bit-identical to the host helper and the issuer-attested value the T6 verifier
// gate cross-checks.
// ---------------------------------------------------------------------------

use crate::holder::{holder_key_digest as holder_digest, holder_pok};

// seed-102 holder key (== IV_PK_X / IV_PK_Y).
global HSK: Field = 0x04c49ec34f100efeb528ac3d436a6e1a2cb6b0c85fab6a485462c74c12a82d15;
global HPK_X: Field = 0x2f55331c1d80c2398a6ca962b853ac337350e2ff4c17f1842024337ed07190c2;
global HPK_Y: Field = 0x10427ec74fc160b890be66dbc372aa61108183ddd27765186f476ff50044ddbe;
global HDIG: Field = 0x19e7f4238df100483b1786ae2bd0e8e1c06fc0660ee1016430e95bf824d6e12b;

// seed-200 holder key (== OV_PK_X / OV_PK_Y), a DIFFERENT key.
global HSK2: Field = 0x0222b007e0222f517ed0c2039ede22d3b0566e6e513acb300be1e091d236dc0a;
global HPK2_X: Field = 0x200dfe61440979d4e8b0827802a9ea8940fe2189c385b838f8305684ce5a56e8;
global HPK2_Y: Field = 0x032de7d8b3f3f23488bd0819b6949e13456dc9a9d315cd7bfa7b87b7666ea421;
global HDIG2: Field = 0x1fcb2bb6901f29951dcdc1d75f7d3bee6eca922a34fcd58c88bdc194dba5a559;

fn holder_hpk() -> Point {
    Point { x: HPK_X, y: HPK_Y }
}

// (H0) CROSS-VECTOR: the in-circuit holder_key_digest is bit-identical to the host
// `sparq_zk::sig::holder_key_digest` (the SECURITY-critical T6 cross-check anchor).
#[test]
fn holder_key_digest_cross_vector() {
    assert_eq(holder_digest(holder_hpk()), HDIG);
    assert_eq(holder_digest(Point { x: HPK2_X, y: HPK2_Y }), HDIG2);
}

// (H1) ACCEPT: knowledge of hsk with hpk = hsk*G AND digest match verifies. The
// holder secret and key are PRIVATE; only `holder_pk_digest` is public.
#[test]
fn holder_pok_accepts_valid_possession() {
    holder_pok(HDIG, HSK, holder_hpk());
}

// (H2) REJECT wrong secret: a key not derived from the proven hpk breaks the
// `hpk == hsk*G` relation (HSK2*G is HPK2, not HPK). A holder who does NOT hold
// the bound secret cannot satisfy it.
#[test(should_fail_with = "holder key mismatch")]
fn holder_pok_rejects_wrong_secret() {
    holder_pok(HDIG, HSK2, holder_hpk());
}

// (H3) REJECT key substitution: presenting a DIFFERENT (self-consistent) key pair
// against the issuer-attested digest HDIG fails the digest binding. This is the
// "malicious holder A substitutes its OWN key" forge: hpk2 = hsk2*G holds, but
// holder_key_digest(hpk2) != HDIG. (Design S4.1: A cannot launder B's credential
// under A's own key.)
#[test(should_fail_with = "holder digest mismatch")]
fn holder_pok_rejects_key_substitution() {
    holder_pok(HDIG, HSK2, Point { x: HPK2_X, y: HPK2_Y });
}

// (H4) REJECT digest mismatch: a tampered public digest (not the one bound to the
// real key) is rejected -- the in-circuit digest of the real key cannot equal it.
#[test(should_fail_with = "holder digest mismatch")]
fn holder_pok_rejects_tampered_digest() {
    holder_pok(HDIG + 1, HSK, holder_hpk());
}

// (H5) REJECT identity holder key (universal-degenerate guard, mirrors
// schnorr_verify's identity-key rejection). The neutral (0,1) is hsk*G only for
// hsk == 0 mod L and carries no possession secret.
#[test(should_fail_with = "identity holder key rejected")]
fn holder_pok_rejects_identity_key() {
    // digest of the neutral point, so only the identity guard (not the digest
    // binding) catches the lie.
    let id = Point { x: 0, y: 1 };
    holder_pok(holder_digest(id), 0, id);
}

// (H6) REJECT off-curve holder key (twist / small-subgroup forgery guard).
#[test(should_fail_with = "point is not on Baby-JubJub")]
fn holder_pok_rejects_off_curve_key() {
    // (1, 1) is not on Baby-JubJub (1 + 1 != 1 + d).
    let off = Point { x: 1, y: 1 };
    holder_pok(holder_digest(off), HSK, off);
}

// The key with one coordinate negated is a point of the curve too. Both coordinates count.
#[test(should_fail_with = "holder key mismatch")]
fn holder_pok_rejects_the_negated_key() {
    let negated = Point { x: -HPK_X, y: HPK_Y };
    holder_pok(holder_digest(negated), HSK, negated);
}

#[test(should_fail_with = "holder key mismatch")]
fn holder_pok_rejects_the_key_with_y_negated() {
    let other = Point { x: HPK_X, y: -HPK_Y };
    holder_pok(holder_digest(other), HSK, other);
}

// The point of order two lies on the axis of the neutral point. No secret gives it.
#[test(should_fail_with = "holder key mismatch")]
fn holder_pok_rejects_the_point_of_order_two() {
    let torsion = Point { x: 0, y: -1 };
    holder_pok(holder_digest(torsion), HSK, torsion);
}

/// A second secret for the same key: the secret plus the order of the group.
global HSK_PLUS_ORDER: Field = HSK + RW_L_MINUS_1 + 1;

#[test(should_fail_with = "number out of range")]
fn holder_pok_rejects_a_secret_beyond_the_group_order() {
    holder_pok(HDIG, HSK_PLUS_ORDER, holder_hpk());
}

fn holder_set_with(hsk: Field, hpk: Point) {
    let root = h2(h2(0, 0), h2(holder_set_leaf(hpk), 0));
    hidden_holder_set::<2>(root, hsk, hpk, 2, [0, h2(0, 0)]);
}

#[test]
fn hidden_holder_set_accepts_a_set_of_one() {
    holder_set_with(HSK, holder_hpk());
}

#[test(should_fail_with = "holder key mismatch")]
fn hidden_holder_set_rejects_the_negated_key() {
    holder_set_with(HSK, Point { x: -HPK_X, y: HPK_Y });
}

#[test(should_fail_with = "holder key mismatch")]
fn hidden_holder_set_rejects_the_key_with_y_negated() {
    holder_set_with(HSK, Point { x: HPK_X, y: -HPK_Y });
}

#[test(should_fail_with = "holder key mismatch")]
fn hidden_holder_set_rejects_the_point_of_order_two() {
    holder_set_with(HSK, Point { x: 0, y: -1 });
}

#[test(should_fail_with = "number out of range")]
fn hidden_holder_set_rejects_a_secret_beyond_the_group_order() {
    holder_set_with(HSK_PLUS_ORDER, holder_hpk());
}

// ---------------------------------------------------------------------------
// [OPUS-4.8] sq-3c00 (HolderPoP hidden-holder-SET tier): in-circuit hidden-holder
// SET membership. Vectors generated by `sparq_zk_compose::holder` from the REAL
// holder set K = {seed100, seed101, seed102, seed103} committed as a depth-2
// Poseidon2 Merkle tree whose leaf is `holder_key_digest(hpk)` (the canonical
// attested holder identity, NOT the issuer `h2(x,y)` shape). The in-set holder is
// seed102 at index 2 (its digest is HDIG, the SAME seed-102 holder key the
// holder_pok vectors above use); the membership path is
// [leaf(seed103), h2(leaf100, leaf101)]. The out-of-set holder is seed200 (the
// HPK2_* / HDIG2 key, NOT in K). NOT-yet-sound (sq-qhy4); no soundness property is
// asserted as achieved.
// ---------------------------------------------------------------------------

use crate::holder::{hidden_holder_set, holder_set_leaf, holder_set_membership};

// holder set K = {seed100, seed101, seed102, seed103} as a depth-2 tree. The
// seed-102 holder (HDIG) is at index 2; its path is [leaf(seed103), node(0,1)].
global HS_ROOT: Field = 0x2764f6597829fa6d121c559b5aee2d9bbf3212490f75198b74025d52e7d97bc9;
global HS_SIB0: Field = 0x1326436cfe5c0e122b2113d1a76160914a63572996e452ff2b4f455574d5e999;
global HS_SIB1: Field = 0x3023a9d3b938915778d33941416030795369f7f6fc2e03b2467546d0d4f5c03c;
global HS_IDX: Field = 2;

// (HS0) The holder-set leaf is the holder-key DIGEST (== HDIG), bit-identical to
// the host `holder_set_root`'s leaf -- distinct from the issuer key-set leaf
// `key_leaf = h2(x, y)` over the same key (the ZKSIG_HK domain tag separates them).
#[test]
fn holder_set_leaf_is_holder_digest() {
    assert_eq(holder_set_leaf(holder_hpk()), HDIG);
}

// (HS1) ACCEPT: the in-set holder's digest folds to the public root along the
// claimed path (the membership gadget alone, isolating it from the key-pair check).
#[test]
fn holder_set_membership_in_set_holds() {
    holder_set_membership::<2>(holder_hpk(), HS_ROOT, HS_IDX, [HS_SIB0, HS_SIB1]);
}

// (HS2) ACCEPT: the FULL hidden-holder-set relation -- possession of hsk
// (hpk = hsk*G) AND membership of holder_key_digest(hpk) in the committed set --
// verifies end-to-end. The holder key, secret, index, and path are ALL private;
// only `holder_set_root` is public (the hidden-holder upgrade over holder_pok,
// which makes the digest public).
#[test]
fn hidden_holder_set_in_set_verifies() {
    hidden_holder_set::<2>(HS_ROOT, HSK, holder_hpk(), HS_IDX, [HS_SIB0, HS_SIB1]);
}

// (HS3) REJECT out-of-set holder: a DIFFERENT (self-consistent) holder key pair
// (seed200, HDIG2) -- the prover knows hsk2 with hpk2 = hsk2*G -- is rejected
// because holder_key_digest(hpk2) is NOT a member of K, so the membership fold
// cannot recompute the public root. This is the holder analogue of the
// hidden_issuer out-of-set-key forge: a real, possessed key that is simply not in
// the set.
#[test(should_fail_with = "holder is not a member of the committed holder set")]
fn hidden_holder_set_out_of_set_holder_rejected() {
    // The out-of-set holder's own valid (hsk2, hpk2), folded against K's root with
    // the in-set member's path (the only path the prover could try to present).
    hidden_holder_set::<2>(
        HS_ROOT,
        HSK2,
        Point { x: HPK2_X, y: HPK2_Y },
        HS_IDX,
        [HS_SIB0, HS_SIB1],
    );
}

// (HS4) REJECT wrong secret: a key not derived from the proven hpk breaks
// `hpk == hsk*G` (HSK2*G is HPK2, not HPK) -- a "holder" who does NOT possess the
// in-set secret cannot satisfy the relation even with the correct path.
#[test(should_fail_with = "holder key mismatch")]
fn hidden_holder_set_wrong_secret_rejected() {
    hidden_holder_set::<2>(HS_ROOT, HSK2, holder_hpk(), HS_IDX, [HS_SIB0, HS_SIB1]);
}

// (HS5) REJECT wrong path: the correct in-set holder with a TAMPERED sibling cannot
// recompute the public root (the prover cannot forge an authentication path).
#[test(should_fail_with = "holder is not a member of the committed holder set")]
fn hidden_holder_set_wrong_path_rejected() {
    hidden_holder_set::<2>(HS_ROOT, HSK, holder_hpk(), HS_IDX, [HS_SIB0 + 1, HS_SIB1]);
}

// (HS6) REJECT index/path mismatch: presenting the in-set holder's path under a
// DIFFERENT claimed index folds the leaf along the wrong directions, so it cannot
// reach the root (a prover cannot reuse another slot's path -- the index bits are
// the fold directions, bound in-circuit).
#[test(should_fail_with = "holder is not a member of the committed holder set")]
fn hidden_holder_set_index_path_mismatch_rejected() {
    // index 0 (dirs [0,0]) with seed-102's path (which is for index 2, dirs [0,1]).
    hidden_holder_set::<2>(HS_ROOT, HSK, holder_hpk(), 0, [HS_SIB0, HS_SIB1]);
}

// (HS7) REJECT identity holder key (universal-degenerate guard, mirrors holder_pok
// / schnorr_verify). The neutral (0,1) is hsk*G only for hsk == 0 mod L and carries
// no possession secret -- rejected before the membership fold can be gamed.
#[test(should_fail_with = "identity holder key rejected")]
fn hidden_holder_set_identity_key_rejected() {
    let id = Point { x: 0, y: 1 };
    hidden_holder_set::<2>(HS_ROOT, 0, id, HS_IDX, [HS_SIB0, HS_SIB1]);
}

// (HS8) REJECT off-curve holder key (twist / small-subgroup forgery guard).
#[test(should_fail_with = "point is not on Baby-JubJub")]
fn hidden_holder_set_off_curve_key_rejected() {
    let off = Point { x: 1, y: 1 };
    hidden_holder_set::<2>(HS_ROOT, HSK, off, HS_IDX, [HS_SIB0, HS_SIB1]);
}

// ---------------------------------------------------------------------------
// One use per period (sq-rsd3v.1): the holder of the set above also shows a hash of its
// secret and an epoch. The epoch and the number are the known answers of the host
// (`known_answers_for_the_circuit` in `crates/sparq-zk/src/nullifier.rs`), for the holder
// seed102. Not externally audited (sq-qhy4).
// ---------------------------------------------------------------------------

use crate::nullifier::{holder_set_once, nullifier_of};

global NF_EPOCH: Field = 0x1ba91f645aeff03888f247259588fc1c9df5f13d3a5c09814b5fca4b714e8d33;
global NF: Field = 0x0e13756d86ae23e50c11cab5faeaa3a56ac043e8f10af8b2664d962edf6ea24d;

fn once(epoch: Field, nullifier: Field, hsk: Field, hpk: Point) {
    holder_set_once::<2>(HS_ROOT, epoch, nullifier, hsk, hpk, HS_IDX, [HS_SIB0, HS_SIB1]);
}

#[test]
fn holder_set_once_accepts_the_number_of_the_holder() {
    assert_eq(nullifier_of(HSK, NF_EPOCH), NF);
    once(NF_EPOCH, NF, HSK, holder_hpk());
}

#[test(should_fail_with = "nullifier is not that of the holder in this period")]
fn holder_set_once_rejects_an_invented_number() {
    once(NF_EPOCH, NF + 1, HSK, holder_hpk());
}

// The number of another period, or of another holder, is of no use here.
#[test(should_fail_with = "nullifier is not that of the holder in this period")]
fn holder_set_once_rejects_the_number_of_another_period() {
    once(NF_EPOCH + 1, NF, HSK, holder_hpk());
}

#[test(should_fail_with = "nullifier is not that of the holder in this period")]
fn holder_set_once_rejects_the_number_of_another_holder() {
    once(NF_EPOCH, nullifier_of(HSK2, NF_EPOCH), HSK, holder_hpk());
}

// A second secret for the same key would give the holder a second number. The scalar
// multiplication can't tell the two apart, so the bound of the secret has to.
#[test(should_fail_with = "number out of range")]
fn holder_set_once_rejects_a_second_secret_for_the_same_key() {
    let second = nullifier_of(HSK_PLUS_ORDER, NF_EPOCH);
    assert(second != NF);
    once(NF_EPOCH, second, HSK_PLUS_ORDER, holder_hpk());
}

#[test(should_fail_with = "holder key mismatch")]
fn holder_set_once_rejects_the_secret_of_another_holder() {
    once(NF_EPOCH, nullifier_of(HSK2, NF_EPOCH), HSK2, holder_hpk());
}

#[test(should_fail_with = "holder is not a member of the committed holder set")]
fn holder_set_once_rejects_a_holder_outside_the_set() {
    let other = Point { x: HPK2_X, y: HPK2_Y };
    once(NF_EPOCH, nullifier_of(HSK2, NF_EPOCH), HSK2, other);
}

// ---------------------------------------------------------------------------
// [OPUS-4.8] sq-bwwl / sq-8mwz: join_eq -- hidden cross-credential JOIN.
// accept + each adversarial reject + the public-input-hiding pin. Tiny (N_A=4,
// N_B=4) monomorphisations; the equality structure is what matters.
// ---------------------------------------------------------------------------
//
// Universe: two credentials sharing the join key JK (a global IRI encoding) at
// graph-A object slot 2 and graph-B subject slot 0 (the `?p` join column).
//   Graph A: { (S1, P, JK) }                  -- ?p in slot 2 (object)
//   Graph B: { (JK, P_OTHER, O2) }            -- ?p in slot 0 (subject)
// So a true join is row_a[2] == row_b[0] == JK, slot_a = 2, slot_b = 0.
global JK: Field = 0xabc123; // the (hidden) shared join-key encoding
global JB: Field = 0xb11d; // the per-presentation blinder

// Build a single-triple graph's commitment over an N=4 bucket (the same
// commit_fold the join relation re-derives from witnessed contents).
fn commit_one(triple: [Field; 3]) -> Field {
    let leaves: [Field; 4] = [h3(triple[0], triple[1], triple[2]), 0, 0, 0];
    commit_fold(leaves, 1)
}

// (J0) Cross-vector: the in-circuit join-value commitment matches the host
// `sparq_zk::sig::join_value_commitment` (single source of truth). The host
// half is pinned in `crates/sparq-zk/src/sig.rs::join_value_commitment_is_*`;
// JOIN_DOMAIN here == SIG_DOMAIN_JOIN there ("ZKSIG_JN" = 0x5a4b5349475f4a4e).
#[test]
fn join_value_commitment_matches_host() {
    assert_eq(JOIN_DOMAIN, 0x5a4b5349475f4a4e);
    // h3(JOIN_DOMAIN, value, blinding) -- the exact preimage the host computes.
    assert_eq(join_value_commitment(JK, JB), h3(JOIN_DOMAIN, JK, JB));
}

// (J1) ACCEPT: two credentials genuinely share JK at the bound slots; the
// equality proves and the hiding commitment binds the join value.
#[test]
fn join_eq_genuine_join_accepts() {
    let row_a = [101, 7, JK]; // (S1, P, JK)
    let row_b = [JK, 8, 202]; // (JK, P_OTHER, O2)
    let enc_a = [row_a, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let enc_b = [row_b, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let commit_a = commit_one(row_a);
    let commit_b = commit_one(row_b);
    let jc = join_value_commitment(JK, JB);
    join_eq_check::<4, 4>(
        commit_a,
        commit_b,
        jc,
        2,
        0,
        enc_a,
        1,
        enc_b,
        1,
        row_a,
        row_b,
        JB,
    );
}

// (J2 / A1) REJECT forged equality: the two slots hold DIFFERENT terms. A prover
// claiming a join of unequal terms has no satisfying witness -- the in-circuit
// equality fails. (Graph B's subject is a DIFFERENT key JK2 != JK.)
#[test(should_fail_with = "join slots are not equal")]
fn join_eq_unequal_slots_rejected() {
    let jk2: Field = 0xdead; // a DIFFERENT join key
    let row_a = [101, 7, JK];
    let row_b = [jk2, 8, 202];
    let enc_a = [row_a, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let enc_b = [row_b, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let commit_a = commit_one(row_a);
    let commit_b = commit_one(row_b);
    // Prover claims equality (and commits to JK), but row_b[0] = jk2 != JK.
    let jc = join_value_commitment(JK, JB);
    join_eq_check::<4, 4>(
        commit_a,
        commit_b,
        jc,
        2,
        0,
        enc_a,
        1,
        enc_b,
        1,
        row_a,
        row_b,
        JB,
    );
}

// (J3 / A2) REJECT row-swap / forged graph: the prover supplies graph-A contents
// that do NOT recommit to the PUBLIC commit_a (it tries to pass a fabricated
// graph the scan proof never attested). The commitment recompute (step 1)
// catches it before any equality is even reached.
#[test(should_fail_with = "graph-A commitment mismatch")]
fn join_eq_forged_graph_a_rejected() {
    let row_a = [101, 7, JK];
    let row_b = [JK, 8, 202];
    let enc_a = [row_a, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let enc_b = [row_b, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let commit_b = commit_one(row_b);
    let jc = join_value_commitment(JK, JB);
    // commit_a is for a DIFFERENT graph (a row the prover does not actually
    // hold) -- it cannot match the re-commit of enc_a.
    let bogus_commit_a = commit_one([999, 999, 999]);
    join_eq_check::<4, 4>(
        bogus_commit_a,
        commit_b,
        jc,
        2,
        0,
        enc_a,
        1,
        enc_b,
        1,
        row_a,
        row_b,
        JB,
    );
}

// (J4 / A2) REJECT join over a row NOT present in the (correctly committed)
// graph: enc_a/commit_a are consistent, but row_a is a triple the graph does not
// contain (it shares JK in slot 2, so the equality WOULD pass, but the
// present-in-graph check fails -- the join must attach to a real credential row).
#[test(should_fail_with = "join row A not present in committed graph A")]
fn join_eq_row_not_in_graph_rejected() {
    let real_a = [101, 7, JK]; // the row actually in graph A
    let row_b = [JK, 8, 202];
    let enc_a = [real_a, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let enc_b = [row_b, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let commit_a = commit_one(real_a);
    let commit_b = commit_one(row_b);
    let jc = join_value_commitment(JK, JB);
    // A fabricated row_a that shares JK in slot 2 but is NOT a row of graph A.
    let phantom_a = [555, 555, JK];
    join_eq_check::<4, 4>(
        commit_a,
        commit_b,
        jc,
        2,
        0,
        enc_a,
        1,
        enc_b,
        1,
        phantom_a,
        row_b,
        JB,
    );
}

// (J5) REJECT a join commitment that does NOT bind the proven join value (the
// prover proves equality on JK but commits to a DIFFERENT value -- equivocation
// guard, design S4.3).
#[test(should_fail_with = "join commitment does not bind the proven join value")]
fn join_eq_wrong_commitment_rejected() {
    let row_a = [101, 7, JK];
    let row_b = [JK, 8, 202];
    let enc_a = [row_a, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let enc_b = [row_b, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let commit_a = commit_one(row_a);
    let commit_b = commit_one(row_b);
    // Commitment to a DIFFERENT value than the join value JK that was proven.
    let wrong_jc = join_value_commitment(0xfeed, JB);
    join_eq_check::<4, 4>(
        commit_a,
        commit_b,
        wrong_jc,
        2,
        0,
        enc_a,
        1,
        enc_b,
        1,
        row_a,
        row_b,
        JB,
    );
}

// (J6) REJECT an out-of-range join slot (must be subject/predicate/object).
#[test(should_fail_with = "join slot out of range (must be subject/predicate/object)")]
fn join_eq_out_of_range_slot_rejected() {
    let row_a = [101, 7, JK];
    let row_b = [JK, 8, 202];
    let enc_a = [row_a, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let enc_b = [row_b, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let commit_a = commit_one(row_a);
    let commit_b = commit_one(row_b);
    let jc = join_value_commitment(JK, JB);
    join_eq_check::<4, 4>(
        commit_a,
        commit_b,
        jc,
        3,
        0,
        enc_a,
        1,
        enc_b,
        1,
        row_a,
        row_b,
        JB,
    );
}

// (J7) PUBLIC-INPUT HIDING PIN (the headline privacy property). The relation's
// PUBLIC interface is exactly [challenge, commit_a, commit_b, join_commitment,
// slot_a, slot_b] (see `join_eq_na16_nb16/src/main.nr`). This test pins that the
// joined term encoding JK is ABSENT from every one of those public artefacts:
//   - commit_a / commit_b are commitments over the WHOLE graph (JK is one of
//     many absorbed leaves -- not recoverable without the full preimage);
//   - join_commitment is HIDING (Poseidon2 over JK *and a secret blinder*), so
//     it differs under a different blinder and is not a bare Enc(JK);
//   - slot_a / slot_b are positions, not values.
// A verifier reading the public inputs never sees JK. (The accept path J1 proves
// the same witnesses verify; here we assert the join VALUE does not equal any
// public field, and that the hiding commitment is blinder-dependent.)
#[test]
fn join_eq_value_absent_from_public_inputs() {
    let row_a = [101, 7, JK];
    let row_b = [JK, 8, 202];
    let commit_a = commit_one(row_a);
    let commit_b = commit_one(row_b);
    let jc = join_value_commitment(JK, JB);
    let slot_a: Field = 2;
    let slot_b: Field = 0;
    // The hidden join value is not literally any public input.
    assert(JK != commit_a);
    assert(JK != commit_b);
    assert(JK != jc);
    assert(JK != slot_a);
    assert(JK != slot_b);
    // The public join artefact is HIDING: the SAME join value under a DIFFERENT
    // blinder yields a different commitment, so the verifier cannot dictionary
    // -attack JK by recomputing a bare encoding (design S1.4 R4).
    let jc_other_blinder = join_value_commitment(JK, JB + 1);
    assert(jc != jc_other_blinder);
    // And the commitment is NOT the bare encoding of the value (which a verifier
    // *could* recompute from a guessed JK) -- the blinder is load-bearing.
    assert(jc != JK);
}

// (J8) ACCEPT a join where the shared key sits at DIFFERENT slots in each
// credential and one graph has MORE than one triple (the join row is selected
// from among several present rows). Exercises select_slot at slot 1 and the
// multi-row present-in-graph sweep.
#[test]
fn join_eq_mixed_slots_multi_row_accepts() {
    // Graph A holds two triples; the join key JK is in slot 1 (predicate-position
    // join, e.g. a reified statement) of the SECOND triple.
    let a0 = [11, 22, 33];
    let a1 = [44, JK, 66];
    let enc_a = [a0, a1, [0, 0, 0], [0, 0, 0]];
    // Graph B holds JK in slot 2 (object).
    let row_b = [77, 88, JK];
    let enc_b = [row_b, [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let commit_a = commit_fold([h3(a0[0], a0[1], a0[2]), h3(a1[0], a1[1], a1[2]), 0, 0], 2);
    let commit_b = commit_one(row_b);
    let jc = join_value_commitment(JK, JB);
    // slot_a = 1 (predicate of a1), slot_b = 2 (object of row_b); join on a1.
    join_eq_check::<4, 4>(
        commit_a,
        commit_b,
        jc,
        1,
        2,
        enc_a,
        2,
        enc_b,
        1,
        a1,
        row_b,
        JB,
    );
}

// Two graphs with `count` of two facts each, committed as they are. The rows join on their
// slots `slot_a` and `slot_b`.
struct JoinCase {
    enc_a: [[Field; 3]; 2],
    count_a: Field,
    enc_b: [[Field; 3]; 2],
    count_b: Field,
    slot_a: Field,
    slot_b: Field,
    row_a: [Field; 3],
    row_b: [Field; 3],
}

impl JoinCase {
    // { (S1 P JK) . (S2 P JK) } and { (JK P_OTHER O1) . (JK P_OTHER O2) }
    fn new() -> Self {
        let enc_a = [[S1, P, JK], [S2, P, JK]];
        let enc_b = [[JK, P_OTHER, O1], [JK, P_OTHER, O2]];
        JoinCase {
            enc_a,
            count_a: 2,
            enc_b,
            count_b: 2,
            slot_a: 2,
            slot_b: 0,
            row_a: enc_a[1],
            row_b: enc_b[1],
        }
    }

    fn check(self) {
        let commit = |enc: [[Field; 3]; 2], count: Field| {
            let leaves = enc.map(|t: [Field; 3]| h3(t[0], t[1], t[2]));
            commit_fold(leaves, if count as u32 <= 2 { count as u32 } else { 2 })
        };
        join_eq_check::<2, 2>(
            commit(self.enc_a, self.count_a),
            commit(self.enc_b, self.count_b),
            join_value_commitment(JK, JB),
            self.slot_a,
            self.slot_b,
            self.enc_a,
            self.count_a,
            self.enc_b,
            self.count_b,
            self.row_a,
            self.row_b,
            JB,
        );
    }
}

#[test]
fn join_eq_accepts_full_graphs() {
    JoinCase::new().check();
}

// FORGE: a row that differs from a fact in one term. The joined value is right.
#[test(should_fail_with = "join row A not present in committed graph A")]
fn join_eq_rejects_a_row_with_another_subject() {
    let mut case = JoinCase::new();
    case.row_a = [999, P, JK];
    case.check();
}

#[test(should_fail_with = "join row A not present in committed graph A")]
fn join_eq_rejects_a_row_with_another_predicate() {
    let mut case = JoinCase::new();
    case.row_a = [S1, 999, JK];
    case.check();
}

#[test(should_fail_with = "join row B not present in committed graph B")]
fn join_eq_rejects_a_row_with_another_object() {
    let mut case = JoinCase::new();
    case.row_b = [JK, P_OTHER, 999];
    case.check();
}

// FORGE: a fact in the first slot behind the committed ones.
#[test(should_fail_with = "join row A not present in committed graph A")]
fn join_eq_rejects_a_row_from_padding() {
    let mut case = JoinCase::new();
    case.count_a = 1;
    case.check();
}

// FORGE: graph B with a fact that the commitment doesn't have.
#[test(should_fail_with = "graph-B commitment mismatch")]
fn join_eq_rejects_a_forged_graph_b() {
    let row_a = [S1, P, JK];
    let row_b = [JK, P_OTHER, O2];
    join_eq_check::<1, 1>(
        commit_fold([h3(row_a[0], row_a[1], row_a[2])], 1),
        commit_fold([h3(JK, P_OTHER, O1)], 1),
        join_value_commitment(JK, JB),
        2,
        0,
        [row_a],
        1,
        [row_b],
        1,
        row_a,
        row_b,
        JB,
    );
}

#[test(should_fail_with = "count exceeds circuit bucket")]
fn join_eq_rejects_too_many_facts_in_graph_a() {
    let mut case = JoinCase::new();
    case.count_a = 3;
    case.check();
}

#[test(should_fail_with = "count exceeds circuit bucket")]
fn join_eq_rejects_too_many_facts_in_graph_b() {
    let mut case = JoinCase::new();
    case.count_b = 3;
    case.check();
}

// ---------------------------------------------------------------------------
// path_reach_check -- accept + adversarial (sq-3kd2g.2 / #1591, record sec 4).
// Tiny (D=3, K=1, N=8) monomorphisation for the single-graph cases; a (D=2,
// K=2, N=4) one for cross-graph chaining, attribution and the strict-ordering
// guard. The padding-forgery negatives are NORMATIVE (record sec 4 req 4).
// ---------------------------------------------------------------------------

// [FABLE-5] Path-test universe: node term encodings (arbitrary nonzero field
// elements; the relation only sees equality structure). The single committed
// graph holds a P-chain NA -> NB -> NC -> ND, a P_OTHER distractor edge
// NB -> ND (so a P-proof cannot shortcut through it), and a P back-edge
// NB -> NA (so a chain may legally revisit nodes -- record sec 4 req 6).
global NA: Field = 401;
global NB: Field = 402;
global NC: Field = 403;
global ND: Field = 404;
global GARBAGE: Field = 0xdead;

fn path_graph() -> ([[[Field; 3]; 8]; 1], [Field; 1], [Field; 1]) {
    let enc: [[[Field; 3]; 8]; 1] = [
        [
            [NA, P, NB],
            [NB, P, NC],
            [NC, P, ND],
            [NB, P_OTHER, ND],
            [NB, P, NA],
            [0, 0, 0],
            [0, 0, 0],
            [0, 0, 0],
        ],
    ];
    let counts: [Field; 1] = [5];
    let mut leaves: [Field; 8] = [0; 8];
    for i in 0..8 {
        leaves[i] = h3(enc[0][i][0], enc[0][i][1], enc[0][i][2]);
    }
    let commitments: [Field; 1] = [commit_fold(leaves, counts[0] as u32)];
    (enc, counts, commitments)
}

global PATH_ATTR: [bool; 1] = [true];

#[test]
fn path_accepts_single_step() {
    let (enc, counts, commitments) = path_graph();
    // NA -P-> NB, one active step; padding nodes unconstrained garbage.
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, NB, false, 3, PATH_ATTR, 1, [NB, GARBAGE, GARBAGE], counts, enc,
    );
}

#[test]
fn path_accepts_full_depth_chain() {
    let (enc, counts, commitments) = path_graph();
    // NA -P-> NB -P-> NC -P-> ND: all D steps active.
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, ND, false, 3, PATH_ATTR, 3, [NB, NC, ND], counts, enc,
    );
}

#[test]
fn path_accepts_shorter_chain_with_garbage_padding() {
    let (enc, counts, commitments) = path_graph();
    // l = 2 < D = 3: the inactive third row carries garbage and must be inert
    // on the ACCEPT side too (an honest shorter chain proves fine).
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, NC, false, 3, PATH_ATTR, 2, [NB, NC, GARBAGE], counts, enc,
    );
}

// Record sec 4 req 6: cycles are harmless for membership -- the chain may revisit
// nodes (NA -P-> NB -P-> NA -P-> NB uses the committed back-edge).
#[test]
fn path_accepts_chain_revisiting_nodes() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, NB, false, 3, PATH_ATTR, 3, [NB, NA, NB], counts, enc,
    );
}

// Record sec 4 req 5 accept side: zero-length path (`p*`) with the endpoint term
// occurring as a NODE (subject and object) of the committed union.
#[test]
fn path_accepts_zero_length_when_allowed() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NC, NC, true, 3, PATH_ATTR, 0, [GARBAGE, GARBAGE, GARBAGE], counts, enc,
    );
}

// The chain cannot jump: (NA, P, NC) is not a committed triple.
#[test(should_fail_with = "chain step not in any committed graph")]
fn path_rejects_uncommitted_step() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, NC, false, 3, PATH_ATTR, 1, [NC, GARBAGE, GARBAGE], counts, enc,
    );
}

// Predicate soundness: NB -> ND exists ONLY under P_OTHER; a P-path proof
// cannot use it (the membership probe carries pred_enc structurally).
#[test(should_fail_with = "chain step not in any committed graph")]
fn path_rejects_wrong_predicate_edge() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NB, ND, false, 3, PATH_ATTR, 1, [ND, GARBAGE, GARBAGE], counts, enc,
    );
}

// Endpoint forgery: an honest single step NA -> NB cannot claim destination ND.
#[test(should_fail_with = "chain does not reach the destination")]
fn path_rejects_wrong_destination() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, ND, false, 3, PATH_ATTR, 1, [NB, GARBAGE, GARBAGE], counts, enc,
    );
}

// NORMATIVE padding forge-negative (record sec 4 req 4, direction 1): a SHORTER
// real chain cannot forge a LONGER claim -- the prover holds only NA -P-> NB
// (l = 1) and crafts the INACTIVE second row to "reach" ND; the pass-through
// padding never advances the endpoint, so the destination check trips.
#[test(should_fail_with = "chain does not reach the destination")]
fn path_rejects_padding_row_extending_the_chain() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, ND, false, 3, PATH_ATTR, 1, [NB, ND, GARBAGE], counts, enc,
    );
}

// NORMATIVE padding forge-negative (record sec 4 req 4, direction 2): declaring
// the crafted row ACTIVE instead (l = 2) walks it into the membership check --
// (NB, P, ND) is not a committed triple.
#[test(should_fail_with = "chain step not in any committed graph")]
fn path_rejects_activating_a_fabricated_step() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, ND, false, 3, PATH_ATTR, 2, [NB, ND, GARBAGE], counts, enc,
    );
}

// `p+` (allow_zero = false) requires at least one step.
#[test(should_fail_with = "zero-length path not allowed for this operator")]
fn path_rejects_zero_length_when_disallowed() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NC, NC, false, 3, PATH_ATTR, 0, [GARBAGE, GARBAGE, GARBAGE], counts, enc,
    );
}

// Record sec 4 req 5: bare src == dst equality is NOT enough for a zero-length
// path -- the term must occur in the committed union.
#[test(should_fail_with = "zero-length endpoint not a node of any committed graph")]
fn path_rejects_zero_length_endpoint_not_committed() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, GARBAGE, GARBAGE, true, 3, [true], 0,
        [GARBAGE, GARBAGE, GARBAGE], counts, enc,
    );
}

// SPARQL's zero-length term universe is the graph's NODES (subjects/objects):
// P occurs only in predicate position, so it is not a zero-length endpoint.
#[test(should_fail_with = "zero-length endpoint not a node of any committed graph")]
fn path_rejects_zero_length_predicate_only_occurrence() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, P, P, true, 3, [true], 0, [GARBAGE, GARBAGE, GARBAGE], counts, enc,
    );
}

// A zero-length claim between DIFFERENT endpoints fails the endpoint check
// (the never-advanced running endpoint is still src).
#[test(should_fail_with = "chain does not reach the destination")]
fn path_rejects_zero_length_unequal_endpoints() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, NB, true, 3, PATH_ATTR, 0, [GARBAGE, GARBAGE, GARBAGE], counts, enc,
    );
}

#[test(should_fail_with = "count exceeds circuit bucket")]
fn path_rejects_length_over_the_bound() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, ND, false, 3, PATH_ATTR, 4, [NB, NC, ND], counts, enc,
    );
}

// Mechanism (a) belt-and-braces: the public depth_bound input must equal the
// member's compile-time D (the VK identity already discloses it; a manifest
// cannot surface a different number).
#[test(should_fail_with = "depth bound does not match the circuit member")]
fn path_rejects_depth_bound_mismatch() {
    let (enc, counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, NB, false, 4, PATH_ATTR, 1, [NB, GARBAGE, GARBAGE], counts, enc,
    );
}

#[test(should_fail_with = "graph commitment mismatch")]
fn path_rejects_tampered_commitment() {
    let (enc, counts, mut commitments) = path_graph();
    commitments[0] += 1;
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, NB, false, 3, PATH_ATTR, 1, [NB, GARBAGE, GARBAGE], counts, enc,
    );
}

// --- cross-graph fixture (D=2, K=2, N=4) ----------------------------------
//
// Graph A holds the chain edges { (NA, P, NB), (NB, P, NC) }; graph B holds
// one unrelated P_OTHER triple. The fixture canonicalises the pair into
// ascending-commitment order (the relation's step-1b contract, exactly like
// `test_graphs`) and returns graph A's canonical index so the attribution
// tests can name the truly-contributing graph regardless of hash order.
fn path_cross_graphs() -> ([[[Field; 3]; 4]; 2], [Field; 2], [Field; 2], u32) {
    let ga: [[Field; 3]; 4] = [[NA, P, NB], [NB, P, NC], [0, 0, 0], [0, 0, 0]];
    let gb: [[Field; 3]; 4] = [[S2, P_OTHER, O2], [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let mut la: [Field; 4] = [0; 4];
    let mut lb: [Field; 4] = [0; 4];
    for i in 0..4 {
        la[i] = h3(ga[i][0], ga[i][1], ga[i][2]);
        lb[i] = h3(gb[i][0], gb[i][1], gb[i][2]);
    }
    let ca = commit_fold(la, 2);
    let cb = commit_fold(lb, 1);
    if ca.lt(cb) {
        ([ga, gb], [2, 1], [ca, cb], 0)
    } else {
        ([gb, ga], [1, 2], [cb, ca], 1)
    }
}

// Accept: the whole chain lives in graph A; graph B contributes nothing --
// and the true attribution says exactly that. The inactive-row corner is
// covered by the D=2 bucket being full here (both steps active).
#[test]
fn path_accepts_with_exact_cross_graph_attribution() {
    let (enc, counts, commitments, idx_a) = path_cross_graphs();
    let mut attr: [bool; 2] = [false, false];
    attr[idx_a] = true;
    path_reach_check::<2, 2, 4>(commitments, P, NA, NC, false, 2, attr, 2, [NB, NC], counts, enc);
}

// Overstating: claiming the non-contributing graph B as a source is rejected
// (the attested set is exact w.r.t. the witnessed chain, both directions).
#[test(should_fail_with = "attribution does not match the witnessed chain's source graphs")]
fn path_rejects_attribution_overstated() {
    let (enc, counts, commitments, _idx_a) = path_cross_graphs();
    path_reach_check::<2, 2, 4>(
        commitments, P, NA, NC, false, 2, [true, true], 2, [NB, NC], counts, enc,
    );
}

// Understating: hiding the contributing graph A is rejected too.
#[test(should_fail_with = "attribution does not match the witnessed chain's source graphs")]
fn path_rejects_attribution_understated() {
    let (enc, counts, commitments, idx_a) = path_cross_graphs();
    let mut attr: [bool; 2] = [false, false];
    attr[1 - idx_a] = true;
    path_reach_check::<2, 2, 4>(commitments, P, NA, NC, false, 2, attr, 2, [NB, NC], counts, enc);
}

// A chain may SPAN graphs: put the two edges in two separate committed graphs
// (canonicalised ascending, like every fixture) -- both source bits are true.
#[test]
fn path_accepts_chain_spanning_two_graphs() {
    let g1: [[Field; 3]; 4] = [[NA, P, NB], [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let g2: [[Field; 3]; 4] = [[NB, P, NC], [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let mut l1: [Field; 4] = [0; 4];
    let mut l2: [Field; 4] = [0; 4];
    for i in 0..4 {
        l1[i] = h3(g1[i][0], g1[i][1], g1[i][2]);
        l2[i] = h3(g2[i][0], g2[i][1], g2[i][2]);
    }
    let c1 = commit_fold(l1, 1);
    let c2 = commit_fold(l2, 1);
    let (enc, commitments) = if c1.lt(c2) {
        ([g1, g2], [c1, c2])
    } else {
        ([g2, g1], [c2, c1])
    };
    path_reach_check::<2, 2, 4>(
        commitments, P, NA, NC, false, 2, ATTR_BOTH, 2, [NB, NC], [1, 1], enc,
    );
}

// ---- path: the last slot, and paths of length zero -------------------------

// A graph that fills its bucket: the edge in the last slot counts.
#[test]
fn path_accepts_a_full_graph() {
    let enc: [[[Field; 3]; 4]; 1] = [[[NA, P, NB], [NB, P, NC], [NC, P, ND], [ND, P, NA]]];
    let commitments = [commit_fold(enc[0].map(|t: [Field; 3]| h3(t[0], t[1], t[2])), 4)];
    path_reach_check::<2, 1, 4>(
        commitments, P, NC, NA, false, 2, PATH_ATTR, 2, [ND, NA], [4], enc,
    );
}

#[test(should_fail_with = "count exceeds circuit bucket")]
fn path_rejects_more_facts_than_the_bucket_holds() {
    let (enc, _counts, commitments) = path_graph();
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, NB, false, 3, PATH_ATTR, 1, [NB, GARBAGE, GARBAGE], [9], enc,
    );
}

/// `term` as the endpoint of a zero-length path over `path_cross_graphs`: NA is only a
/// subject there and NC only an object, both in graph A. S2 is only in graph B.
fn zero_length_path(term: Field, attributed_to_a: bool, attributed_to_b: bool) {
    let (enc, counts, commitments, idx_a) = path_cross_graphs();
    let mut attribution: [bool; 2] = [attributed_to_b; 2];
    attribution[idx_a] = attributed_to_a;
    path_reach_check::<2, 2, 4>(
        commitments, P, term, term, true, 2, attribution, 0, [GARBAGE; 2], counts, enc,
    );
}

#[test]
fn path_accepts_zero_length_at_a_term_of_one_graph() {
    zero_length_path(NA, true, false);
    zero_length_path(NC, true, false);
    zero_length_path(S2, false, true);
    zero_length_path(O2, false, true);
}

#[test(should_fail_with = "attribution does not match the witnessed chain's source graphs")]
fn path_rejects_zero_length_attributed_to_a_graph_without_the_term() {
    zero_length_path(NA, true, true);
}

// The start of a longer path may be a term of a graph that gives no step. That graph
// is no source of the answer.
#[test]
fn path_attributes_steps_not_the_start_of_a_longer_path() {
    let g1: [[Field; 3]; 4] = [[NA, P, NB], [0; 3], [0; 3], [0; 3]];
    let g2: [[Field; 3]; 4] = [[NA, P_OTHER, NC], [0; 3], [0; 3], [0; 3]];
    let root = |g: [[Field; 3]; 4]| commit_fold(g.map(|t: [Field; 3]| h3(t[0], t[1], t[2])), 1);
    let (c1, c2) = (root(g1), root(g2));
    let (enc, commitments, attribution) = if c1.lt(c2) {
        ([g1, g2], [c1, c2], [true, false])
    } else {
        ([g2, g1], [c2, c1], [false, true])
    };
    path_reach_check::<2, 2, 4>(
        commitments, P, NA, NB, true, 2, attribution, 1, [NB, GARBAGE], [1, 1], enc,
    );
}

// Family guard 1b carries over: duplicate (non-increasing) commitments are
// rejected before any chain logic.
#[test(should_fail_with = "number out of range, or digits of another number")]
fn path_rejects_duplicate_commitments() {
    let (enc, counts, commitments) = path_graph();
    let enc2: [[[Field; 3]; 8]; 2] = [enc[0], enc[0]];
    let counts2: [Field; 2] = [counts[0], counts[0]];
    let commitments2: [Field; 2] = [commitments[0], commitments[0]];
    path_reach_check::<3, 2, 8>(
        commitments2, P, NA, NB, false, 3, ATTR_BOTH, 1, [NB, GARBAGE, GARBAGE], counts2, enc2,
    );
}

// [FABLE-5] SLOT-padding forgery (the scan relation's other padding surface,
// orthogonal to the CHAIN-padding negatives above): a fabricated row parked in
// an INACTIVE slot (index >= counts[g]). The commitment recompute still passes
// (commit_fold only folds the first counts[g] leaves), so the membership probe
// is the only thing standing between this row and a forged chain step -- it
// must not see slot indices beyond the committed count.
#[test(should_fail_with = "chain step not in any committed graph")]
fn path_rejects_fabricated_row_in_inactive_slot() {
    let (mut enc, counts, commitments) = path_graph();
    // Slot 5 is beyond counts[0] = 5: plant the missing shortcut (NA, P, ND).
    enc[0][5] = [NA, P, ND];
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, ND, false, 3, PATH_ATTR, 1, [ND, GARBAGE, GARBAGE], counts, enc,
    );
}

// Same slot-padding surface for the zero-length occurrence witness (record
// sec 4 req 5): an endpoint term occurring ONLY in an inactive slot is NOT a
// node of the committed union.
#[test(should_fail_with = "zero-length endpoint not a node of any committed graph")]
fn path_rejects_zero_length_occurrence_in_inactive_slot() {
    let (mut enc, counts, commitments) = path_graph();
    enc[0][5] = [GARBAGE, P, GARBAGE];
    path_reach_check::<3, 1, 8>(
        commitments, P, GARBAGE, GARBAGE, true, 3, PATH_ATTR, 0,
        [GARBAGE, GARBAGE, GARBAGE], counts, enc,
    );
}

// ---------------------------------------------------------------------------
// [FABLE-5] sq-apwxw: Mutation-pinning tests for the reviewer-identified
// surviving mutants (escalated review comment, 2026-07-06).
// ---------------------------------------------------------------------------

// --- Item 1: padding-row attribution gate (`active &` in contrib) -----------
//
// Fixture (D=2, K=2, N=4): graph A holds the single chain edge (NA, P, NB);
// graph B holds (NB, P, ND) -- the chain's endpoint NB appears as the SUBJECT of
// graph B's committed triple. The prover witnesses: src=NA, dst=NB, path_len=1,
// nodes=[NB, ND]. Step 0 is ACTIVE (NA-P->NB, attributed to A). Step 1 is
// INACTIVE: nodes[1]=ND, but `cur` stays at NB (pass-through) and the inactive
// step must NOT attribute graph B even though graph B contains (NB, P, ND) and
// `present_g` would be true for that step.
//
// Without `active &` in `contrib[g] |= active & present_g`, graph B would be
// spuriously attributed at the inactive step (provenance forgery). The accept
// test pins that the correct circuit accepts [A only]; the reject test pins that
// claiming [A,B] is rejected -- both mutations kill the surviving `contrib` mutant.
fn path_graph_k2_attr_inactive() -> ([[[Field; 3]; 4]; 2], [Field; 2], [Field; 2], u32) {
    // Graph A: the chain edge only. Graph B: (NB, P, ND) -- NB is the chain
    // endpoint; an inactive padding row nodes[1]=ND walks into this triple's
    // "present" check but the step is inactive and must not attribute.
    let ga: [[Field; 3]; 4] = [[NA, P, NB], [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let gb: [[Field; 3]; 4] = [[NB, P, ND], [0, 0, 0], [0, 0, 0], [0, 0, 0]];
    let mut la: [Field; 4] = [0; 4];
    let mut lb: [Field; 4] = [0; 4];
    for i in 0..4 {
        la[i] = h3(ga[i][0], ga[i][1], ga[i][2]);
        lb[i] = h3(gb[i][0], gb[i][1], gb[i][2]);
    }
    let ca = commit_fold(la, 1);
    let cb = commit_fold(lb, 1);
    // Canonicalise into ascending-commitment order (step-1b contract).
    if ca.lt(cb) {
        ([ga, gb], [1, 1], [ca, cb], 0)
    } else {
        ([gb, ga], [1, 1], [cb, ca], 1)
    }
}

// ACCEPT: chain NA-P->NB lives in graph A only; graph B's committed triple
// (NB,P,ND) is not visited by any ACTIVE step, so the true attribution is
// [A only]. The real circuit accepts; the mutant (missing `active &`) would
// compute [A,B] and fail the attribution assertion here.
#[test]
fn path_accepts_inactive_row_does_not_attribute_graph_b() {
    let (enc, counts, commitments, idx_a) = path_graph_k2_attr_inactive();
    let mut attr: [bool; 2] = [false, false];
    attr[idx_a] = true;
    // nodes[1] = ND (inactive): cur stays NB; graph B's (NB,P,ND) is not attributed.
    path_reach_check::<2, 2, 4>(commitments, P, NA, NB, false, 2, attr, 1, [NB, ND], counts, enc);
}

// REJECT: claiming that graph B (which contributes only via the INACTIVE step)
// is also a source -- the correct circuit's exact attribution check catches the
// overstatement. (The mutant would accept [A,B] and pass this through, revealing it.)
#[test(should_fail_with = "attribution does not match the witnessed chain's source graphs")]
fn path_rejects_inactive_row_attribution_overstatement() {
    let (enc, counts, commitments, _idx_a) = path_graph_k2_attr_inactive();
    // Claim both graphs contributed, but only graph A's chain edge was active.
    path_reach_check::<2, 2, 4>(
        commitments, P, NA, NB, false, 2, [true, true], 1, [NB, ND], counts, enc,
    );
}

// --- Item 2: padding-advance direction -- forged dst in the LAST padding row --
//
// Sibling to `path_rejects_padding_row_extending_the_chain`: the forged destination
// ND is planted in the LAST (index 2) padding row instead of index 1. The pass-
// through guard applies to ALL inactive rows regardless of position; the endpoint
// check must still fail. This shape is exactly the "strongest witness" the escalated
// reviewer verified manually on the PR head -- now pinned as a permanent test.
#[test(should_fail_with = "chain does not reach the destination")]
fn path_rejects_padding_row_forged_dst_in_last_slot() {
    let (enc, counts, commitments) = path_graph();
    // l=1 (only NA-P->NB active); nodes=[NB, GARBAGE, ND]: the forged destination
    // ND is in the last (index 2) padding row. Inactive steps cannot advance cur.
    path_reach_check::<3, 1, 8>(
        commitments, P, NA, ND, false, 3, PATH_ATTR, 1, [NB, GARBAGE, ND], counts, enc,
    );
}

// ---------------------------------------------------------------------------
// derivation_check -- accept + forge-and-verify (sq-rsd3v.2, #2614). Tiny
// (K=1, N=4, M=4) monomorphisation. Schema encodings are arbitrary distinct
// nonzero constants (the relation only cares about equality structure).
// ---------------------------------------------------------------------------

global D_TYPE: Field = 31; // rdf:type
global D_SUBCLASS: Field = 32; // rdfs:subClassOf
global D_SUBPROP: Field = 33; // rdfs:subPropertyOf
global D_DOMAIN: Field = 34; // rdfs:domain
global D_RANGE: Field = 35; // rdfs:range
global D_X: Field = 101; // an instance
global D_C1: Field = 201; // a class
global D_C2: Field = 202; // a superclass
global D_GHOST: Field = 777; // a fabricated class NOT in the committed graph

fn d_schema() -> [Field; 5] {
    [D_TYPE, D_SUBCLASS, D_SUBPROP, D_DOMAIN, D_RANGE]
}

// The committed base graph: { (X type C1), (C1 subClassOf C2) } in an N=4
// bucket. Returns (enc, counts, commitments). The rdfs9 firing over these two
// facts entails (X type C2) -- WITHOUT disclosing the two base facts.
fn d_graph() -> ([[[Field; 3]; 4]; 1], [u32; 1], [Field; 1]) {
    let enc: [[[Field; 3]; 4]; 1] = [[
        [D_X, D_TYPE, D_C1],
        [D_C1, D_SUBCLASS, D_C2],
        [0, 0, 0],
        [0, 0, 0],
    ]];
    let counts: [u32; 1] = [2];
    let mut leaves: [Field; 4] = [0; 4];
    for i in 0..4 {
        leaves[i] = h3(enc[0][i][0], enc[0][i][1], enc[0][i][2]);
    }
    let commitments: [Field; 1] = [commit_fold(leaves, 2)];
    (enc, counts, commitments)
}

// ACCEPT: the honest DAG -- two anchored leaves feeding one rdfs9 firing whose
// conclusion is the disclosed derived row (X type C2). The base facts are
// HIDDEN (private `enc`/`prem`/`concl`); only `root` is public.
#[test]
fn derivation_accepts_grounded_rdfs9() {
    let (enc, counts, commitments) = d_graph();
    let rule: [u32; 4] = [RULE_LEAF, RULE_LEAF, RULE_RDFS9, RULE_LEAF];
    let concl: [[Field; 3]; 4] = [
        [D_X, D_TYPE, D_C1], // leaf, anchored to the graph
        [D_C1, D_SUBCLASS, D_C2], // leaf, anchored to the graph
        [D_X, D_TYPE, D_C2], // rdfs9 firing (the derived row)
        [0, 0, 0], // inactive padding
    ];
    let prem: [[[Field; 3]; 2]; 4] = [
        [[0, 0, 0], [0, 0, 0]],
        [[0, 0, 0], [0, 0, 0]],
        [[D_X, D_TYPE, D_C1], [D_C1, D_SUBCLASS, D_C2]], // chain to nodes 0,1
        [[0, 0, 0], [0, 0, 0]],
    ];
    derivation_check::<1, 4, 4>(
        commitments, d_schema(), [D_X, D_TYPE, D_C2], counts, enc, 3, rule, prem, concl,
    );
}

// FORGE-AND-VERIFY (the core soundness regression): an rdfs9 firing whose
// antecedents are about a FABRICATED class C_GHOST that is neither in the
// committed graph nor derived by any earlier node. The rule SHAPE is satisfied
// (so shape alone cannot catch it), but the premises are ungrounded -- there is
// no anchored leaf and no earlier conclusion for them -- so the proof MUST fail
// closed. This is the "ungrounded/forged antecedent must fail-closed" property.
#[test(should_fail_with = "derivation premise not grounded")]
fn derivation_rejects_ungrounded_antecedent() {
    let (enc, counts, commitments) = d_graph();
    // node0: a genuine anchored leaf; node1: the forged rdfs9 over C_GHOST.
    let rule: [u32; 4] = [RULE_LEAF, RULE_RDFS9, RULE_LEAF, RULE_LEAF];
    let concl: [[Field; 3]; 4] = [
        [D_C1, D_SUBCLASS, D_C2], // leaf, anchored (real)
        [D_X, D_TYPE, D_C2], // forged rdfs9 conclusion (still claims X type C2)
        [0, 0, 0],
        [0, 0, 0],
    ];
    let prem: [[[Field; 3]; 2]; 4] = [
        [[0, 0, 0], [0, 0, 0]],
        // shape-valid rdfs9 over a GHOST class: (X type GHOST),(GHOST sCO C2).
        // Neither premise is an earlier conclusion nor a committed fact.
        [[D_X, D_TYPE, D_GHOST], [D_GHOST, D_SUBCLASS, D_C2]],
        [[0, 0, 0], [0, 0, 0]],
        [[0, 0, 0], [0, 0, 0]],
    ];
    derivation_check::<1, 4, 4>(
        commitments, d_schema(), [D_X, D_TYPE, D_C2], counts, enc, 2, rule, prem, concl,
    );
}

// FORGE variant: a LEAF claiming a base fact that is NOT in the committed graph
// (a fabricated antecedent smuggled in as an "asserted" leaf) must fail the
// membership anchor -- the privacy upgrade's soundness anchor (design step 3).
#[test(should_fail_with = "derivation leaf not present in committed graph")]
fn derivation_rejects_leaf_absent_from_graph() {
    let (enc, counts, commitments) = d_graph();
    let rule: [u32; 4] = [RULE_LEAF, RULE_LEAF, RULE_RDFS9, RULE_LEAF];
    let concl: [[Field; 3]; 4] = [
        [D_X, D_TYPE, D_GHOST], // leaf claiming a fact NOT in the graph
        [D_GHOST, D_SUBCLASS, D_C2], // leaf claiming a fact NOT in the graph
        [D_X, D_TYPE, D_C2],
        [0, 0, 0],
    ];
    let prem: [[[Field; 3]; 2]; 4] = [
        [[0, 0, 0], [0, 0, 0]],
        [[0, 0, 0], [0, 0, 0]],
        [[D_X, D_TYPE, D_GHOST], [D_GHOST, D_SUBCLASS, D_C2]],
        [[0, 0, 0], [0, 0, 0]],
    ];
    derivation_check::<1, 4, 4>(
        commitments, d_schema(), [D_X, D_TYPE, D_C2], counts, enc, 3, rule, prem, concl,
    );
}

// REJECT: the disclosed derived row must bind to the DAG's terminal conclusion.
// A prover who proves a valid derivation of (X type C2) cannot present it as a
// proof of a DIFFERENT row.
#[test(should_fail_with = "derivation root not bound to the disclosed derived row")]
fn derivation_rejects_root_mismatch() {
    let (enc, counts, commitments) = d_graph();
    let rule: [u32; 4] = [RULE_LEAF, RULE_LEAF, RULE_RDFS9, RULE_LEAF];
    let concl: [[Field; 3]; 4] = [
        [D_X, D_TYPE, D_C1],
        [D_C1, D_SUBCLASS, D_C2],
        [D_X, D_TYPE, D_C2],
        [0, 0, 0],
    ];
    let prem: [[[Field; 3]; 2]; 4] = [
        [[0, 0, 0], [0, 0, 0]],
        [[0, 0, 0], [0, 0, 0]],
        [[D_X, D_TYPE, D_C1], [D_C1, D_SUBCLASS, D_C2]],
        [[0, 0, 0], [0, 0, 0]],
    ];
    // The proof derives (X type C2) but claims the row (X type C1).
    derivation_check::<1, 4, 4>(
        commitments, d_schema(), [D_X, D_TYPE, D_C1], counts, enc, 3, rule, prem, concl,
    );
}

// The flat commitment of the first `count` rows, as the issuer computes it.
fn d_commit<let N: u32>(rows: [[Field; 3]; N], count: u32) -> Field {
    let mut leaves: [Field; N] = [0; N];
    for i in 0..N {
        leaves[i] = h3(rows[i][0], rows[i][1], rows[i][2]);
    }
    commit_fold(leaves, count)
}

global D_RULES: [u32; 6] =
    [RULE_RDFS9, RULE_RDFS7, RULE_RDFS2, RULE_RDFS3, RULE_RDFS5, RULE_RDFS11];

// A valid firing of each rule: [first premise, second premise, conclusion]. All terms
// that the rule does not force to be equal are different.
fn d_firing(rule: u32) -> [[Field; 3]; 3] {
    let (x, y, a, b, c) = (101, 102, 201, 202, 203);
    if rule == RULE_RDFS9 {
        [[x, D_TYPE, a], [a, D_SUBCLASS, b], [x, D_TYPE, b]]
    } else if rule == RULE_RDFS7 {
        [[a, D_SUBPROP, b], [x, a, y], [x, b, y]]
    } else if rule == RULE_RDFS2 {
        [[a, D_DOMAIN, c], [x, a, y], [x, D_TYPE, c]]
    } else if rule == RULE_RDFS3 {
        [[a, D_RANGE, c], [x, a, y], [y, D_TYPE, c]]
    } else if rule == RULE_RDFS5 {
        [[a, D_SUBPROP, b], [b, D_SUBPROP, c], [a, D_SUBPROP, c]]
    } else {
        [[a, D_SUBCLASS, b], [b, D_SUBCLASS, c], [a, D_SUBCLASS, c]]
    }
}

// Each rule accepts its own firing and no other rule's, and an unknown tag accepts none.
#[test]
fn derivation_rules_accept_only_their_own_shape() {
    for i in 0..6 {
        let f = d_firing(D_RULES[i]);
        for j in 0..6 {
            let ok = rule_shape_ok(D_RULES[j], f[0], f[1], f[2], d_schema());
            assert_eq(ok, i == j);
        }
        assert(!rule_shape_ok(RULE_LEAF, f[0], f[1], f[2], d_schema()));
        assert(!rule_shape_ok(7, f[0], f[1], f[2], d_schema()));
    }
}

// No term of a firing can be replaced. The two exceptions are the terms that the rule
// drops: the object of a `domain` firing and the subject of a `range` firing.
#[test]
fn derivation_rules_bind_every_term() {
    for i in 0..6 {
        for t in 0..3 {
            for pos in 0..3 {
                let mut f = d_firing(D_RULES[i]);
                f[t][pos] = D_GHOST;
                let dropped = ((D_RULES[i] == RULE_RDFS2) & (t == 1) & (pos == 2))
                    | ((D_RULES[i] == RULE_RDFS3) & (t == 1) & (pos == 0));
                let ok = rule_shape_ok(D_RULES[i], f[0], f[1], f[2], d_schema());
                assert_eq(ok, dropped);
            }
        }
    }
}

// A row is in the graph only if all three of its terms are the same.
#[test]
fn derivation_compares_all_three_terms_of_a_row() {
    let row = [D_X, D_TYPE, D_C1];
    for pos in 0..3 {
        let mut other = row;
        other[pos] = D_GHOST;
        assert(row_present_in([other, row], 2, row));
        assert(!row_present_in([other, row], 1, row));
    }
}

// Two committed graphs, in each of them one premise of an rdfs9 firing.
fn d_two_graphs() -> ([[[Field; 3]; 4]; 2], [u32; 2], [Field; 2]) {
    let mut enc: [[[Field; 3]; 4]; 2] = [[[0; 3]; 4]; 2];
    enc[0][0] = [D_X, D_TYPE, D_C1];
    enc[1][0] = [D_C1, D_SUBCLASS, D_C2];
    (enc, [1, 1], [d_commit(enc[0], 1), d_commit(enc[1], 1)])
}

#[test]
fn derivation_accepts_premises_from_two_graphs() {
    let (enc, counts, commitments) = d_two_graphs();
    let f = [[D_X, D_TYPE, D_C1], [D_C1, D_SUBCLASS, D_C2], [D_X, D_TYPE, D_C2]];
    derivation_check::<2, 4, 3>(
        commitments, d_schema(), f[2], counts, enc, 3, [RULE_LEAF, RULE_LEAF, RULE_RDFS9],
        [[[0; 3]; 2], [[0; 3]; 2], [f[0], f[1]]], f,
    );
}

// Three facts and two rules, where the second rule uses the conclusion of the first:
// (X type C1), (C1 subClassOf C2), (C2 subClassOf C3) gives (X type C3).
fn d_chain(first_rule_premises: [[Field; 3]; 2]) {
    let c3: Field = 203;
    let mut enc: [[[Field; 3]; 4]; 1] = [[[0; 3]; 4]; 1];
    enc[0][0] = [D_X, D_TYPE, D_C1];
    enc[0][1] = [D_C1, D_SUBCLASS, D_C2];
    enc[0][2] = [D_C2, D_SUBCLASS, c3];
    let step = [D_C1, D_SUBCLASS, c3];
    let row = [D_X, D_TYPE, c3];
    let concl = [enc[0][0], enc[0][1], enc[0][2], step, row, [0; 3]];
    let none: [[Field; 3]; 2] = [[0; 3]; 2];
    let prem = [none, none, none, first_rule_premises, [enc[0][0], step], none];
    let rule = [RULE_LEAF, RULE_LEAF, RULE_LEAF, RULE_RDFS11, RULE_RDFS9, RULE_LEAF];
    derivation_check::<1, 4, 6>(
        [d_commit(enc[0], 3)], d_schema(), row, [3], enc, 5, rule, prem, concl,
    );
}

#[test]
fn derivation_accepts_a_chain_of_rules() {
    d_chain([[D_C1, D_SUBCLASS, D_C2], [D_C2, D_SUBCLASS, 203]]);
}

#[test(should_fail_with = "derivation step violates its rule shape")]
fn derivation_rejects_a_chain_with_a_broken_step() {
    // The two facts in the wrong order: both are in the graph, but the rule does not fit.
    d_chain([[D_C2, D_SUBCLASS, 203], [D_C1, D_SUBCLASS, D_C2]]);
}

// A statement must not support itself. (C2 subClassOf C2) is a fact, so (GHOST type C2)
// follows from (GHOST type C2) by a correct rdfs9 firing.
#[test(should_fail_with = "derivation premise not grounded")]
fn derivation_rejects_a_step_that_rests_on_its_own_conclusion() {
    let reflexive = [D_C2, D_SUBCLASS, D_C2];
    let claim = [D_GHOST, D_TYPE, D_C2];
    let mut enc: [[[Field; 3]; 4]; 1] = [[[0; 3]; 4]; 1];
    enc[0][0] = reflexive;
    derivation_check::<1, 4, 2>(
        [d_commit(enc[0], 1)], d_schema(), claim, [1], enc, 2, [RULE_LEAF, RULE_RDFS9],
        [[[0; 3]; 2], [claim, reflexive]], [reflexive, claim],
    );
}

// Two steps must not support each other either: the first one rests on a later one.
#[test(should_fail_with = "derivation premise not grounded")]
fn derivation_rejects_a_premise_from_a_later_step() {
    let reflexive = [D_C2, D_SUBCLASS, D_C2];
    let claim = [D_GHOST, D_TYPE, D_C2];
    let mut enc: [[[Field; 3]; 4]; 1] = [[[0; 3]; 4]; 1];
    enc[0][0] = reflexive;
    derivation_check::<1, 4, 3>(
        [d_commit(enc[0], 1)], d_schema(), claim, [1], enc, 3,
        [RULE_LEAF, RULE_RDFS9, RULE_RDFS9],
        [[[0; 3]; 2], [claim, reflexive], [claim, reflexive]], [reflexive, claim, claim],
    );
}

#[test(should_fail_with = "derivation step violates its rule shape")]
fn derivation_rejects_an_unknown_rule() {
    let (enc, counts, commitments) = d_graph();
    let f = [[D_X, D_TYPE, D_C1], [D_C1, D_SUBCLASS, D_C2], [D_X, D_TYPE, D_C2]];
    derivation_check::<1, 4, 3>(
        commitments, d_schema(), f[2], counts, enc, 3, [RULE_LEAF, RULE_LEAF, 7],
        [[[0; 3]; 2], [[0; 3]; 2], [f[0], f[1]]], f,
    );
}

// A fact in an unused slot is not part of the graph, although the prover can write one there.
#[test(should_fail_with = "derivation leaf not present in committed graph")]
fn derivation_rejects_a_leaf_in_an_unused_slot() {
    let (graph, counts, commitments) = d_graph();
    let mut enc = graph;
    let planted = [D_X, D_TYPE, D_GHOST];
    enc[0][2] = planted;
    derivation_check::<1, 4, 1>(
        commitments, d_schema(), planted, counts, enc, 1, [RULE_LEAF], [[[0; 3]; 2]], [planted],
    );
}

#[test(should_fail_with = "graph commitment mismatch")]
fn derivation_rejects_a_changed_graph() {
    let (graph, counts, commitments) = d_graph();
    let mut enc = graph;
    let planted = [D_X, D_TYPE, D_GHOST];
    enc[0][0] = planted;
    derivation_check::<1, 4, 1>(
        commitments, d_schema(), planted, counts, enc, 1, [RULE_LEAF], [[[0; 3]; 2]], [planted],
    );
}

#[test(should_fail_with = "graph size exceeds circuit bucket")]
fn derivation_rejects_more_facts_than_slots() {
    let (enc, _, commitments) = d_graph();
    let row = [D_X, D_TYPE, D_C1];
    derivation_check::<1, 4, 1>(
        commitments, d_schema(), row, [5], enc, 1, [RULE_LEAF], [[[0; 3]; 2]], [row],
    );
}

#[test(should_fail_with = "node_count exceeds circuit bucket")]
fn derivation_rejects_more_steps_than_slots() {
    let (enc, counts, commitments) = d_graph();
    let row = [D_X, D_TYPE, D_C1];
    derivation_check::<1, 4, 1>(
        commitments, d_schema(), row, counts, enc, 2, [RULE_LEAF], [[[0; 3]; 2]], [row],
    );
}

#[test(should_fail_with = "derivation root not bound to the disclosed derived row")]
fn derivation_rejects_an_empty_derivation() {
    let (enc, counts, commitments) = d_graph();
    let row = [D_X, D_TYPE, D_C1];
    derivation_check::<1, 4, 1>(
        commitments, d_schema(), row, counts, enc, 0, [RULE_LEAF], [[[0; 3]; 2]], [row],
    );
}

// ---------------------------------------------------------------------------
// sameas -- union-find canonicalisation + representative-membership
// (sq-rsd3v.6, #3265). Tiny (K=1, N=8, U=4) monomorphisation. Term encodings
// are arbitrary distinct nonzero constants (the relation only cares about
// equality structure), exactly as the derivation_check tests above.
// ---------------------------------------------------------------------------

global SA_SAMEAS: Field = 41; // owl:sameAs (the PUBLIC vocabulary encoding)
global SA_P: Field = 51; // <worksAt>
global SA_O: Field = 61; // <acme>
global SA_A: Field = 101; // <alice>
global SA_B: Field = 102; // <alice-2>, committed sameAs <alice>
global SA_C: Field = 103; // <alice-3>, committed sameAs <alice-2>
global SA_GHOST: Field = 999; // a term with NO committed sameAs edge

// The committed base graph, in an N=8 bucket:
//   { (A P O), (A sameAs B), (B sameAs C) }
// so A ~ B ~ C, and (C P O) is entailed under OWL-RL eq-rep-s WITHOUT
// disclosing (A P O) or either equality.
fn sa_graph() -> ([[[Field; 3]; 8]; 1], [u32; 1], [Field; 1]) {
    let enc: [[[Field; 3]; 8]; 1] = [[
        [SA_A, SA_P, SA_O],
        [SA_A, SA_SAMEAS, SA_B],
        [SA_B, SA_SAMEAS, SA_C],
        [0, 0, 0],
        [0, 0, 0],
        [0, 0, 0],
        [0, 0, 0],
        [0, 0, 0],
    ]];
    let counts: [u32; 1] = [3];
    let mut leaves: [Field; 8] = [0; 8];
    for i in 0..8 {
        leaves[i] = h3(enc[0][i][0], enc[0][i][1], enc[0][i][2]);
    }
    let commitments: [Field; 1] = [commit_fold(leaves, 3)];
    (enc, counts, commitments)
}

// The HONEST spanning forest of the committed sameAs edges, rooted at A:
//   entry 0: A -> A (root)
//   entry 1: B -> A, parent 0, justified by (A sameAs B)
//   entry 2: C -> A, parent 1, justified by (B sameAs C)
// Entry 3 is inactive padding (entry_count = 3).
fn sa_table() -> ([Field; 4], [Field; 4], [u32; 4], u32) {
    ([SA_A, SA_B, SA_C, 0], [SA_A, SA_A, SA_A, 0], [0, 0, 1, 3], 3)
}

// canon_of reads the representative for a table member and is the IDENTITY on
// a term with no entry (OWL-RL eq-ref: every term is its own class). Padding
// entries are invisible.
#[test]
fn canon_of_maps_members_and_fixes_strangers() {
    let (mem, rep, _parent, n) = sa_table();
    assert(canon_of(mem, rep, n, SA_A) == SA_A);
    assert(canon_of(mem, rep, n, SA_B) == SA_A);
    assert(canon_of(mem, rep, n, SA_C) == SA_A);
    // Not a member: its own representative.
    assert(canon_of(mem, rep, n, SA_P) == SA_P);
    assert(canon_of(mem, rep, n, SA_GHOST) == SA_GHOST);
    // Idempotence (module-doc L3).
    assert(canon_of(mem, rep, n, canon_of(mem, rep, n, SA_C)) == SA_A);
}

// ACCEPT: (C P O) is entailed from the hidden base triple (A P O) via the
// two-edge equality chain A ~ B ~ C. Only `row` is public; the base triple,
// its slot, and the whole equality chain stay private.
#[test]
fn sameas_accepts_row_rewritten_across_the_equality_chain() {
    let (enc, counts, commitments) = sa_graph();
    let (mem, rep, parent, n) = sa_table();
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_C, SA_P, SA_O], counts, enc, n, mem, rep, parent, 0, 0,
    );
}

// FORGE (the core soundness regression -- the OVER-MERGE): a prover adds a
// table entry merging a fabricated term into A's class WITHOUT any committed
// `A owl:sameAs GHOST` triple, then claims A's facts for it. Constraints 3a/3b
// are all satisfied (the parent is earlier, the representative agrees), so
// shape alone cannot catch it -- only the committed-edge anchor can.
#[test(should_fail_with = "canon merge not justified by a committed owl:sameAs triple")]
fn sameas_rejects_unjustified_merge() {
    let (enc, counts, commitments) = sa_graph();
    let mem: [Field; 4] = [SA_A, SA_B, SA_C, SA_GHOST];
    let rep: [Field; 4] = [SA_A, SA_A, SA_A, SA_A];
    let parent: [u32; 4] = [0, 0, 1, 0];
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_GHOST, SA_P, SA_O], counts, enc, 4, mem, rep, parent, 0, 0,
    );
}

// FORGE: the representative must be constant along a tree edge. A non-root
// that keeps its own representative would let a prover split a class (and, in
// the general table, launder a merge through an intermediate).
#[test(should_fail_with = "canon entry disagrees with its parent's representative")]
fn sameas_rejects_representative_break() {
    let (enc, counts, commitments) = sa_graph();
    let mem: [Field; 4] = [SA_A, SA_B, SA_C, 0];
    // Entry 1 is a non-root but claims itself as representative.
    let rep: [Field; 4] = [SA_A, SA_B, SA_A, 0];
    let parent: [u32; 4] = [0, 0, 1, 3];
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_C, SA_P, SA_O], counts, enc, 3, mem, rep, parent, 0, 0,
    );
}

// FORGE: a forward-referencing parent. Without the strict-backwards rule a
// prover could build a CYCLE of mutually-justifying entries with no root, and
// the induction that makes the forest well-founded would have no base case.
#[test(should_fail_with = "canon parent is not an earlier entry")]
fn sameas_rejects_forward_parent() {
    let (enc, counts, commitments) = sa_graph();
    let mem: [Field; 4] = [SA_A, SA_B, SA_C, 0];
    let rep: [Field; 4] = [SA_A, SA_A, SA_A, 0];
    // Entry 1 points FORWARD at entry 2.
    let parent: [u32; 4] = [0, 2, 1, 3];
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_C, SA_P, SA_O], counts, enc, 3, mem, rep, parent, 0, 0,
    );
}

// FORGE: duplicate members would make `canon_of` multi-valued (the prover picks
// whichever representative suits the row), breaking idempotence -- L3.
#[test(should_fail_with = "duplicate member in canon table")]
fn sameas_rejects_duplicate_member() {
    let (enc, counts, commitments) = sa_graph();
    // Entry 2 re-enters B (already at index 1). Its edge is separately
    // justified by the committed (A sameAs B), so ONLY uniqueness catches it.
    let mem: [Field; 4] = [SA_A, SA_B, SA_B, 0];
    let rep: [Field; 4] = [SA_A, SA_A, SA_A, 0];
    let parent: [u32; 4] = [0, 0, 0, 3];
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_B, SA_P, SA_O], counts, enc, 3, mem, rep, parent, 0, 0,
    );
}

// FORGE: an HONEST table cannot license a row outside the proven class. GHOST
// has no entry, so canon(GHOST) = GHOST != A = canon(A) -- the representative-
// membership step is what refuses it.
#[test(should_fail_with = "disclosed row is not the committed triple up to owl:sameAs")]
fn sameas_rejects_row_outside_the_class() {
    let (enc, counts, commitments) = sa_graph();
    let (mem, rep, parent, n) = sa_table();
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_GHOST, SA_P, SA_O], counts, enc, n, mem, rep, parent, 0, 0,
    );
}

// FORGE: the base triple must be an ACTIVE slot. Slot 3 is the first
// of the padding, so a fabricated base fact smuggled into it has no witness.
#[test(should_fail_with = "witnessed base triple is not an active committed slot")]
fn sameas_rejects_base_triple_in_padding() {
    let (mut enc, counts, commitments) = sa_graph();
    let (mem, rep, parent, n) = sa_table();
    enc[0][3] = [SA_A, SA_P, SA_GHOST];
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_C, SA_P, SA_GHOST], counts, enc, n, mem, rep, parent, 0, 3,
    );
}

// ACCEPT: the same class with C as its representative, so that each committed equality is
// used the other way round (owl:sameAs is symmetric).
#[test]
fn sameas_accepts_equalities_in_both_directions() {
    let (enc, counts, commitments) = sa_graph();
    let mem = [SA_C, SA_B, SA_A, 0];
    let rep = [SA_C, SA_C, SA_C, 0];
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_C, SA_P, SA_O], counts, enc, 3, mem, rep, [0, 0, 1, 3], 0, 0,
    );
}

// Two graphs of which each has a part: { (A P O), (A sameAs B) } and { (B P2 C), (D sameAs A) }.
// The table has two entries that were merged into A, and terms behind its end that break
// every rule. Nobody may look at those.
global SA_D: Field = 104;
global SA_P2: Field = 52;

fn sa_two_graphs(row: [Field; 3], src_graph: u32) {
    let enc = [
        [[SA_A, SA_P, SA_O], [SA_A, SA_SAMEAS, SA_B]],
        [[SA_B, SA_P2, SA_C], [SA_D, SA_SAMEAS, SA_A]],
    ];
    let commitments = enc.map(|graph: [[Field; 3]; 2]| commit_fold(
        graph.map(|t: [Field; 3]| h3(t[0], t[1], t[2])),
        2,
    ));
    let mem = [SA_A, SA_B, SA_D, SA_A, SA_GHOST];
    let rep = [SA_A, SA_A, SA_A, SA_GHOST, SA_A];
    sameas_entails_row::<2, 2, 5>(
        commitments, SA_SAMEAS, row, [2, 2], enc, 3, mem, rep, [0, 0, 0, 9, 9], src_graph, 0,
    );
}

#[test]
fn sameas_accepts_facts_and_equalities_of_two_graphs() {
    sa_two_graphs([SA_D, SA_P, SA_O], 0);
    sa_two_graphs([SA_B, SA_P, SA_O], 0);
    sa_two_graphs([SA_D, SA_P2, SA_C], 1);
}

// FORGE: an equality behind the end of the table, which nothing justifies.
#[test(should_fail_with = "disclosed row is not the committed triple up to owl:sameAs")]
fn sameas_rejects_an_equality_behind_the_table() {
    sa_two_graphs([SA_GHOST, SA_P, SA_O], 0);
}

#[test(should_fail_with = "disclosed row is not the committed triple up to owl:sameAs")]
fn sameas_rejects_another_predicate() {
    sa_two_graphs([SA_D, SA_P2, SA_O], 0);
}

#[test(should_fail_with = "disclosed row is not the committed triple up to owl:sameAs")]
fn sameas_rejects_another_object() {
    sa_two_graphs([SA_D, SA_P, SA_C], 0);
}

// FORGE: a class whose first entry has another representative than itself. Each entry after
// it agrees, so all facts about A would hold for GHOST.
#[test(should_fail_with = "canon root is not its own representative")]
fn sameas_rejects_a_root_with_another_representative() {
    let (enc, counts, commitments) = sa_graph();
    let (mem, _, parent, n) = sa_table();
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_GHOST, SA_P, SA_O], counts, enc, n, mem, [SA_GHOST; 4], parent, 0, 0,
    );
}

// FORGE: an equality written into the witnessed graph.
#[test(should_fail_with = "graph commitment mismatch")]
fn sameas_rejects_a_changed_graph() {
    let (mut enc, counts, commitments) = sa_graph();
    let (_, rep, parent, n) = sa_table();
    enc[0][2] = [SA_B, SA_SAMEAS, SA_GHOST];
    let mem = [SA_A, SA_B, SA_GHOST, 0];
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_GHOST, SA_P, SA_O], counts, enc, n, mem, rep, parent, 0, 0,
    );
}

// FORGE: an equality in the first slot behind the committed facts. The commitment says
// nothing about it.
#[test(should_fail_with = "canon merge not justified by a committed owl:sameAs triple")]
fn sameas_rejects_an_equality_in_padding() {
    let (mut enc, counts, commitments) = sa_graph();
    enc[0][3] = [SA_A, SA_SAMEAS, SA_GHOST];
    let mem = [SA_A, SA_GHOST, 0, 0];
    let rep = [SA_A, SA_A, 0, 0];
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_GHOST, SA_P, SA_O], counts, enc, 2, mem, rep, [0; 4], 0, 0,
    );
}

// Two classes in one table, A ~ B and C ~ D.
fn sa_two_classes(rep_of_d: Field, row: [Field; 3]) {
    let enc = [[[SA_A, SA_P, SA_O], [SA_A, SA_SAMEAS, SA_B], [SA_C, SA_SAMEAS, SA_D]]];
    let commitments = [commit_fold(enc[0].map(|t: [Field; 3]| h3(t[0], t[1], t[2])), 3)];
    let mem = [SA_A, SA_B, SA_C, SA_D];
    let rep = [SA_A, SA_A, SA_C, rep_of_d];
    sameas_entails_row::<1, 3, 4>(
        commitments, SA_SAMEAS, row, [3], enc, 4, mem, rep, [0, 0, 2, 2], 0, 0,
    );
}

#[test]
fn sameas_accepts_two_classes() {
    sa_two_classes(SA_C, [SA_B, SA_P, SA_O]);
}

// FORGE: D is merged into C, but takes the representative of the other class.
#[test(should_fail_with = "canon entry disagrees with its parent's representative")]
fn sameas_rejects_a_representative_of_another_class() {
    sa_two_classes(SA_A, [SA_D, SA_P, SA_O]);
}

#[test(should_fail_with = "graph size exceeds circuit bucket")]
fn sameas_rejects_too_many_facts() {
    let (enc, _, commitments) = sa_graph();
    let (mem, rep, parent, n) = sa_table();
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_C, SA_P, SA_O], [9], enc, n, mem, rep, parent, 0, 0,
    );
}

#[test(should_fail_with = "entry_count exceeds circuit bucket")]
fn sameas_rejects_too_many_entries() {
    let (enc, counts, commitments) = sa_graph();
    let (mem, rep, parent, _) = sa_table();
    sameas_entails_row::<1, 8, 4>(
        commitments, SA_SAMEAS, [SA_C, SA_P, SA_O], counts, enc, 5, mem, rep, parent, 0, 0,
    );
}

// ---------------------------------------------------------------------------
// n3_derivation_check -- witnessed-rule-shape N3 derivation over a
// DATASET-SUPPLIED rule graph, plus the math: builtin gadget whitelist
// (sq-rsd3v.3, #2946). Tiny (K=1, N=4, R=2, P=2, C=1, M=4, V=3)
// monomorphisation, with O=0 where no number is calculated with. IRI encodings
// are arbitrary distinct nonzero constants (the relation only cares about equality
// structure), exactly as the derivation_check / sameas tests above; LITERAL operand
// encodings are DERIVED through `signed_int_encoding`, digit by digit, because the
// builtin gadgets bind them to their canonical xsd:integer token.
// ---------------------------------------------------------------------------

global N3_WORKS_AT: Field = 71;
global N3_LOCATED_IN: Field = 72;
global N3_BASED_IN: Field = 73;
global N3_SALARY: Field = 74;
global N3_HIGH_EARNER: Field = 75;
global N3_YES: Field = 76;
global N3_X: Field = 111; // a well-paid person based in NL
global N3_Y: Field = 112; // a low-paid person (the comparison's negative case)
global N3_ACME: Field = 113;
global N3_NL: Field = 114;
global N3_GHOST: Field = 777; // fabricated: in neither the graph nor the rules

// The committed base graph:
//   { (X worksAt ACME), (ACME locatedIn NL), (X salary "50"), (Y salary "10") }
fn n3_graph(l50: Field, l10: Field) -> ([[[Field; 3]; 4]; 1], [u32; 1], [Field; 1]) {
    let enc: [[[Field; 3]; 4]; 1] = [[
        [N3_X, N3_WORKS_AT, N3_ACME],
        [N3_ACME, N3_LOCATED_IN, N3_NL],
        [N3_X, N3_SALARY, l50],
        [N3_Y, N3_SALARY, l10],
    ]];
    let counts: [u32; 1] = [4];
    let mut leaves: [Field; 4] = [0; 4];
    for i in 0..4 {
        leaves[i] = h3(enc[0][i][0], enc[0][i][1], enc[0][i][2]);
    }
    let commitments: [Field; 1] = [commit_fold(leaves, 4)];
    (enc, counts, commitments)
}

// The DATASET-SUPPLIED rule graph (the thing an N3 dataset ships and its author
// signs), as witnessed shapes:
//   rule 0: { ?x worksAt ?c . ?c locatedIn ?r }        => { ?x basedIn ?r }
//   rule 1: { ?x salary ?s . ?s math:greaterThan 20 }  => { ?x highEarner yes }
// Variable ids: ?x = 0, ?c/?s = 1, ?r = 2.
//
// Rule 1's comparison atom shows the slot-1 repurposing: a builtin's predicate
// is carried by the TAG, so slot 1 holds no pattern (it is only an operand for
// binary arithmetic). Slot 0 is `?s`, slot 2 the constant bound.
fn n3_rules(
    l20: Field,
) -> ([u32; 2], [u32; 2], [[u32; 2]; 2], [[[u32; 3]; 2]; 2], [[[Field; 3]; 2]; 2], [[[u32; 3]; 2]; 2], [[[u32; 3]; 1]; 2], [[[Field; 3]; 1]; 2], [[[u32; 3]; 1]; 2]) {
    let prem_len: [u32; 2] = [2, 2];
    let concl_len: [u32; 2] = [1, 1];
    let prem_builtin: [[u32; 2]; 2] =
        [[BUILTIN_NONE, BUILTIN_NONE], [BUILTIN_NONE, BUILTIN_GREATER_THAN]];
    let prem_kind: [[[u32; 3]; 2]; 2] = [
        [[SLOT_VAR, SLOT_CONST, SLOT_VAR], [SLOT_VAR, SLOT_CONST, SLOT_VAR]],
        [[SLOT_VAR, SLOT_CONST, SLOT_VAR], [SLOT_VAR, SLOT_CONST, SLOT_CONST]],
    ];
    let prem_konst: [[[Field; 3]; 2]; 2] = [
        [[0, N3_WORKS_AT, 0], [0, N3_LOCATED_IN, 0]],
        [[0, N3_SALARY, 0], [0, 0, l20]],
    ];
    let prem_var: [[[u32; 3]; 2]; 2] = [[[0, 0, 1], [1, 0, 2]], [[0, 0, 1], [1, 0, 0]]];
    let concl_kind: [[[u32; 3]; 1]; 2] =
        [[[SLOT_VAR, SLOT_CONST, SLOT_VAR]], [[SLOT_VAR, SLOT_CONST, SLOT_CONST]]];
    let concl_konst: [[[Field; 3]; 1]; 2] =
        [[[0, N3_BASED_IN, 0]], [[0, N3_HIGH_EARNER, N3_YES]]];
    let concl_var: [[[u32; 3]; 1]; 2] = [[[0, 0, 2]], [[0, 0, 0]]];
    (
        prem_len, concl_len, prem_builtin, prem_kind, prem_konst, prem_var, concl_kind,
        concl_konst, concl_var,
    )
}

// The rule author as ISSUER: the root the rule graph is committed under. The
// prover must reproduce every committed shape bit-for-bit to match it.
fn n3_rules_root(
    prem_len: [u32; 2],
    concl_len: [u32; 2],
    prem_builtin: [[u32; 2]; 2],
    prem_kind: [[[u32; 3]; 2]; 2],
    prem_konst: [[[Field; 3]; 2]; 2],
    prem_var: [[[u32; 3]; 2]; 2],
    concl_kind: [[[u32; 3]; 1]; 2],
    concl_konst: [[[Field; 3]; 1]; 2],
    concl_var: [[[u32; 3]; 1]; 2],
) -> Field {
    let mut leaves: [Field; 2] = [0; 2];
    for r in 0..2 {
        leaves[r] = rule_leaf(
            prem_len[r],
            concl_len[r],
            prem_builtin[r],
            prem_kind[r],
            prem_konst[r],
            prem_var[r],
            concl_kind[r],
            concl_konst[r],
            concl_var[r],
        );
    }
    commit_fold(leaves, 2)
}

// ACCEPT: the honest DAG for the pure-join rule 0 -- two anchored leaves feeding
// one firing whose conclusion is the disclosed derived row (X basedIn NL). The
// base facts AND the rule text are HIDDEN (all private); only the commitments,
// the rule-set root and `root` are public.
#[test]
fn n3_accepts_a_committed_join_rule() {
    let (l50, _, _) = signed_int_encoding(false, [53, 48]); // "50"
    let (l10, _, _) = signed_int_encoding(false, [49, 48]); // "10"
    let (l20, _, _) = signed_int_encoding(false, [50, 48]); // "20"
    let (enc, counts, commitments) = n3_graph(l50, l10);
    let (pl, cl, pb, pk, pko, pv, ck, cko, cv) = n3_rules(l20);
    let rules_root = n3_rules_root(pl, cl, pb, pk, pko, pv, ck, cko, cv);

    let node_is_leaf: [bool; 4] = [true, true, false, false];
    let node_rule: [u32; 4] = [0, 0, 0, 0];
    let node_concl: [u32; 4] = [0, 0, 0, 0];
    let node_subst: [[Field; 3]; 4] =
        [[0, 0, 0], [0, 0, 0], [N3_X, N3_ACME, N3_NL], [0, 0, 0]];
    let node_out: [[Field; 3]; 4] = [
        [N3_X, N3_WORKS_AT, N3_ACME], // leaf, anchored to the graph
        [N3_ACME, N3_LOCATED_IN, N3_NL], // leaf, anchored to the graph
        [N3_X, N3_BASED_IN, N3_NL], // rule 0 firing (the derived row)
        [0, 0, 0], // inactive padding
    ];
    n3_derivation_check::<1, 4, 2, 2, 1, 4, 3, 0>(
        commitments,
        rules_root,
        [N3_X, N3_BASED_IN, N3_NL],
        counts,
        enc,
        2,
        pl,
        cl,
        pb,
        pk,
        pko,
        pv,
        ck,
        cko,
        cv,
        3,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        [],
        [],
    );
}

// ACCEPT: the whitelisted `math:greaterThan` gadget. Rule 1 fires over the
// hidden (X salary "50") with the committed bound "20"; the operand encodings
// are bound to their canonical xsd:integer tokens and the verdict is
// `signed_verdict` reused verbatim.
#[test]
fn n3_accepts_a_whitelisted_math_comparison() {
    let (l50, _, _) = signed_int_encoding(false, [53, 48]);
    let (l10, _, _) = signed_int_encoding(false, [49, 48]);
    let (l20, _, _) = signed_int_encoding(false, [50, 48]);
    let (enc, counts, commitments) = n3_graph(l50, l10);
    let (pl, cl, pb, pk, pko, pv, ck, cko, cv) = n3_rules(l20);
    let rules_root = n3_rules_root(pl, cl, pb, pk, pko, pv, ck, cko, cv);

    let node_is_leaf: [bool; 4] = [true, false, false, false];
    let node_rule: [u32; 4] = [0, 1, 0, 0];
    let node_concl: [u32; 4] = [0, 0, 0, 0];
    let node_subst: [[Field; 3]; 4] = [[0, 0, 0], [N3_X, l50, 0], [0, 0, 0], [0, 0, 0]];
    let node_out: [[Field; 3]; 4] = [
        [N3_X, N3_SALARY, l50], // leaf, anchored to the graph
        [N3_X, N3_HIGH_EARNER, N3_YES], // rule 1 firing (the derived row)
        [0, 0, 0],
        [0, 0, 0],
    ];
    n3_derivation_check::<1, 4, 2, 2, 1, 4, 3, 2>(
        commitments,
        rules_root,
        [N3_X, N3_HIGH_EARNER, N3_YES],
        counts,
        enc,
        2,
        pl,
        cl,
        pb,
        pk,
        pko,
        pv,
        ck,
        cko,
        cv,
        2,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        [false; 2],
        [50, 20],
    );
}

// FORGE-AND-VERIFY (the headline soundness regression for THIS bead): the
// prover INVENTS a rule. Everything else is honest -- the graph is real, the
// leaves are anchored, the firing is a perfectly well-formed instance of the
// rule it cites, and the rule is even SAFE -- but the shape it cites is not the
// shape the rule author committed, so only the rule-set root can catch it. This
// is what "the proof says WHOSE rules" buys (design sec 4.1 move 1).
#[test(should_fail_with = "rule-set commitment mismatch")]
fn n3_rejects_an_uncommitted_rule_shape() {
    let (l50, _, _) = signed_int_encoding(false, [53, 48]);
    let (l10, _, _) = signed_int_encoding(false, [49, 48]);
    let (l20, _, _) = signed_int_encoding(false, [50, 48]);
    let (enc, counts, commitments) = n3_graph(l50, l10);
    let (pl, cl, pb, pk, pko, pv, ck, cko, cv) = n3_rules(l20);
    // The root the rule AUTHOR published, over the honest shapes.
    let rules_root = n3_rules_root(pl, cl, pb, pk, pko, pv, ck, cko, cv);

    // The prover rewrites rule 0's conclusion to `{ ?x basedIn GHOST }` so a
    // single honest firing "derives" a row about a place nobody asserted.
    let mut ck2 = ck;
    let mut cko2 = cko;
    ck2[0][0] = [SLOT_VAR, SLOT_CONST, SLOT_CONST];
    cko2[0][0] = [0, N3_BASED_IN, N3_GHOST];

    let node_is_leaf: [bool; 4] = [true, true, false, false];
    let node_rule: [u32; 4] = [0, 0, 0, 0];
    let node_concl: [u32; 4] = [0, 0, 0, 0];
    let node_subst: [[Field; 3]; 4] =
        [[0, 0, 0], [0, 0, 0], [N3_X, N3_ACME, N3_NL], [0, 0, 0]];
    let node_out: [[Field; 3]; 4] = [
        [N3_X, N3_WORKS_AT, N3_ACME],
        [N3_ACME, N3_LOCATED_IN, N3_NL],
        [N3_X, N3_BASED_IN, N3_GHOST],
        [0, 0, 0],
    ];
    n3_derivation_check::<1, 4, 2, 2, 1, 4, 3, 0>(
        commitments,
        rules_root,
        [N3_X, N3_BASED_IN, N3_GHOST],
        counts,
        enc,
        2,
        pl,
        cl,
        pb,
        pk,
        pko,
        pv,
        ck2,
        cko2,
        cv,
        3,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        [],
        [],
    );
}

// FORGE: an UNSAFE rule -- one whose conclusion carries a variable the premise
// never binds -- must be REJECTED, not approximated (design sec 4.3). Note the
// rule set here is COMMITTED honestly (the root is recomputed over the unsafe
// shape), i.e. the dataset really does ship this rule; it is still refused,
// because the substitution is a PRIVATE witness, so an unbound conclusion
// variable lets the prover CHOOSE the derived row (here: GHOST). This is the
// safety condition doing real soundness work, not style.
#[test(should_fail_with = "rule is unsafe: a conclusion variable is not bound in the premise")]
fn n3_rejects_unsafe_rule_with_unbound_conclusion_variable() {
    let (l50, _, _) = signed_int_encoding(false, [53, 48]);
    let (l10, _, _) = signed_int_encoding(false, [49, 48]);
    let (l20, _, _) = signed_int_encoding(false, [50, 48]);
    let (enc, counts, commitments) = n3_graph(l50, l10);
    let (pl_honest, cl, pb, pk, pko, pv, ck, cko, cv) = n3_rules(l20);
    let mut pl = pl_honest;
    // Rule 0 loses its second premise atom, so ?r (var 2) is no longer bound --
    // but the conclusion `{ ?x basedIn ?r }` still mentions it.
    pl[0] = 1;
    let rules_root = n3_rules_root(pl, cl, pb, pk, pko, pv, ck, cko, cv);

    let node_is_leaf: [bool; 4] = [true, false, false, false];
    let node_rule: [u32; 4] = [0, 0, 0, 0];
    let node_concl: [u32; 4] = [0, 0, 0, 0];
    // ?r is freely chosen as GHOST -- exactly the forgery safety forbids.
    let node_subst: [[Field; 3]; 4] =
        [[0, 0, 0], [N3_X, N3_ACME, N3_GHOST], [0, 0, 0], [0, 0, 0]];
    let node_out: [[Field; 3]; 4] = [
        [N3_X, N3_WORKS_AT, N3_ACME],
        [N3_X, N3_BASED_IN, N3_GHOST],
        [0, 0, 0],
        [0, 0, 0],
    ];
    n3_derivation_check::<1, 4, 2, 2, 1, 4, 3, 0>(
        commitments,
        rules_root,
        [N3_X, N3_BASED_IN, N3_GHOST],
        counts,
        enc,
        2,
        pl,
        cl,
        pb,
        pk,
        pko,
        pv,
        ck,
        cko,
        cv,
        2,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        [],
        [],
    );
}

// FORGE: an UNGROUNDED antecedent. The rule is committed and honest and the
// firing satisfies its shape, but the substitution names a company nobody
// asserted, so neither premise is an earlier conclusion nor an anchored leaf.
#[test(should_fail_with = "n3 premise not grounded")]
fn n3_rejects_ungrounded_premise() {
    let (l50, _, _) = signed_int_encoding(false, [53, 48]);
    let (l10, _, _) = signed_int_encoding(false, [49, 48]);
    let (l20, _, _) = signed_int_encoding(false, [50, 48]);
    let (enc, counts, commitments) = n3_graph(l50, l10);
    let (pl, cl, pb, pk, pko, pv, ck, cko, cv) = n3_rules(l20);
    let rules_root = n3_rules_root(pl, cl, pb, pk, pko, pv, ck, cko, cv);

    let node_is_leaf: [bool; 4] = [true, false, false, false];
    let node_rule: [u32; 4] = [0, 0, 0, 0];
    let node_concl: [u32; 4] = [0, 0, 0, 0];
    let node_subst: [[Field; 3]; 4] =
        [[0, 0, 0], [N3_X, N3_GHOST, N3_NL], [0, 0, 0], [0, 0, 0]];
    let node_out: [[Field; 3]; 4] = [
        [N3_X, N3_WORKS_AT, N3_ACME], // a genuine anchored leaf
        [N3_X, N3_BASED_IN, N3_NL], // fired over (X worksAt GHOST),(GHOST locatedIn NL)
        [0, 0, 0],
        [0, 0, 0],
    ];
    n3_derivation_check::<1, 4, 2, 2, 1, 4, 3, 0>(
        commitments,
        rules_root,
        [N3_X, N3_BASED_IN, N3_NL],
        counts,
        enc,
        2,
        pl,
        cl,
        pb,
        pk,
        pko,
        pv,
        ck,
        cko,
        cv,
        2,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        [],
        [],
    );
}

// FORGE: a LEAF claiming a base fact that is not in the committed graph -- a
// fabricated antecedent smuggled in as an "asserted" fact. This is the
// hidden-antecedent soundness anchor: because leaves are PRIVATE, membership in
// C(G) is the only thing standing behind them.
#[test(should_fail_with = "n3 derivation leaf not present in committed graph")]
fn n3_rejects_leaf_absent_from_graph() {
    let (l50, _, _) = signed_int_encoding(false, [53, 48]);
    let (l10, _, _) = signed_int_encoding(false, [49, 48]);
    let (l20, _, _) = signed_int_encoding(false, [50, 48]);
    let (enc, counts, commitments) = n3_graph(l50, l10);
    let (pl, cl, pb, pk, pko, pv, ck, cko, cv) = n3_rules(l20);
    let rules_root = n3_rules_root(pl, cl, pb, pk, pko, pv, ck, cko, cv);

    let node_is_leaf: [bool; 4] = [true, true, false, false];
    let node_rule: [u32; 4] = [0, 0, 0, 0];
    let node_concl: [u32; 4] = [0, 0, 0, 0];
    let node_subst: [[Field; 3]; 4] =
        [[0, 0, 0], [0, 0, 0], [N3_X, N3_ACME, N3_GHOST], [0, 0, 0]];
    let node_out: [[Field; 3]; 4] = [
        [N3_X, N3_WORKS_AT, N3_ACME],
        [N3_ACME, N3_LOCATED_IN, N3_GHOST], // NOT a committed triple
        [N3_X, N3_BASED_IN, N3_GHOST],
        [0, 0, 0],
    ];
    n3_derivation_check::<1, 4, 2, 2, 1, 4, 3, 0>(
        commitments,
        rules_root,
        [N3_X, N3_BASED_IN, N3_GHOST],
        counts,
        enc,
        2,
        pl,
        cl,
        pb,
        pk,
        pko,
        pv,
        ck,
        cko,
        cv,
        3,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        [],
        [],
    );
}

// FORGE: the whitelisted comparison gadget must actually HOLD. Y's committed
// salary is "10", which is NOT greater than the rule's bound "20", so rule 1
// cannot fire for Y even though every operand binding is honest.
#[test(should_fail_with = "math: comparison builtin does not hold")]
fn n3_rejects_a_false_math_comparison() {
    let (l50, _, _) = signed_int_encoding(false, [53, 48]);
    let (l10, _, _) = signed_int_encoding(false, [49, 48]);
    let (l20, _, _) = signed_int_encoding(false, [50, 48]);
    let (enc, counts, commitments) = n3_graph(l50, l10);
    let (pl, cl, pb, pk, pko, pv, ck, cko, cv) = n3_rules(l20);
    let rules_root = n3_rules_root(pl, cl, pb, pk, pko, pv, ck, cko, cv);

    let node_is_leaf: [bool; 4] = [true, false, false, false];
    let node_rule: [u32; 4] = [0, 1, 0, 0];
    let node_concl: [u32; 4] = [0, 0, 0, 0];
    let node_subst: [[Field; 3]; 4] = [[0, 0, 0], [N3_Y, l10, 0], [0, 0, 0], [0, 0, 0]];
    let node_out: [[Field; 3]; 4] = [
        [N3_Y, N3_SALARY, l10],
        [N3_Y, N3_HIGH_EARNER, N3_YES],
        [0, 0, 0],
        [0, 0, 0],
    ];
    n3_derivation_check::<1, 4, 2, 2, 1, 4, 3, 2>(
        commitments,
        rules_root,
        [N3_Y, N3_HIGH_EARNER, N3_YES],
        counts,
        enc,
        2,
        pl,
        cl,
        pb,
        pk,
        pko,
        pv,
        ck,
        cko,
        cv,
        2,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        [false; 2],
        [10, 20],
    );
}

// FORGE: lying about a builtin OPERAND's value. Y's salary really is "10", but
// the prover witnesses the number 50 to make the comparison come out true.
// The operand's term ENCODING is what the graph committed, and 50 has another
// one, so the operand is none of the numbers.
#[test(should_fail_with = "builtin operand is not one of the witnessed numbers")]
fn n3_rejects_a_relabelled_builtin_operand() {
    let (l50, _, _) = signed_int_encoding(false, [53, 48]);
    let (l10, _, _) = signed_int_encoding(false, [49, 48]);
    let (l20, _, _) = signed_int_encoding(false, [50, 48]);
    let (enc, counts, commitments) = n3_graph(l50, l10);
    let (pl, cl, pb, pk, pko, pv, ck, cko, cv) = n3_rules(l20);
    let rules_root = n3_rules_root(pl, cl, pb, pk, pko, pv, ck, cko, cv);

    let node_is_leaf: [bool; 4] = [true, false, false, false];
    let node_rule: [u32; 4] = [0, 1, 0, 0];
    let node_concl: [u32; 4] = [0, 0, 0, 0];
    let node_subst: [[Field; 3]; 4] = [[0, 0, 0], [N3_Y, l10, 0], [0, 0, 0], [0, 0, 0]];
    let node_out: [[Field; 3]; 4] = [
        [N3_Y, N3_SALARY, l10],
        [N3_Y, N3_HIGH_EARNER, N3_YES],
        [0, 0, 0],
        [0, 0, 0],
    ];
    n3_derivation_check::<1, 4, 2, 2, 1, 4, 3, 2>(
        commitments,
        rules_root,
        [N3_Y, N3_HIGH_EARNER, N3_YES],
        counts,
        enc,
        2,
        pl,
        cl,
        pb,
        pk,
        pko,
        pv,
        ck,
        cko,
        cv,
        2,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        [false; 2],
        [50, 20],
    );
}

// FORGE: citing a rule index outside the committed set (here `rule_count = 2`,
// so index 5 names no rule at all). Fails closed rather than defaulting to some
// rule.
#[test(should_fail_with = "node cites a rule outside the committed rule set")]
fn n3_rejects_a_rule_index_outside_the_committed_set() {
    let (l50, _, _) = signed_int_encoding(false, [53, 48]);
    let (l10, _, _) = signed_int_encoding(false, [49, 48]);
    let (l20, _, _) = signed_int_encoding(false, [50, 48]);
    let (enc, counts, commitments) = n3_graph(l50, l10);
    let (pl, cl, pb, pk, pko, pv, ck, cko, cv) = n3_rules(l20);
    let rules_root = n3_rules_root(pl, cl, pb, pk, pko, pv, ck, cko, cv);

    let node_is_leaf: [bool; 4] = [true, false, false, false];
    let node_rule: [u32; 4] = [0, 5, 0, 0];
    let node_concl: [u32; 4] = [0, 0, 0, 0];
    let node_subst: [[Field; 3]; 4] =
        [[0, 0, 0], [N3_X, N3_ACME, N3_NL], [0, 0, 0], [0, 0, 0]];
    let node_out: [[Field; 3]; 4] = [
        [N3_X, N3_WORKS_AT, N3_ACME],
        [N3_X, N3_BASED_IN, N3_NL],
        [0, 0, 0],
        [0, 0, 0],
    ];
    n3_derivation_check::<1, 4, 2, 2, 1, 4, 3, 0>(
        commitments,
        rules_root,
        [N3_X, N3_BASED_IN, N3_NL],
        counts,
        enc,
        2,
        pl,
        cl,
        pb,
        pk,
        pko,
        pv,
        ck,
        cko,
        cv,
        2,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        [],
        [],
    );
}

// REJECT: the disclosed derived row must bind to the DAG's terminal conclusion.
// A prover who proves a valid derivation of (X basedIn NL) cannot present it as
// a proof of a DIFFERENT row.
#[test(should_fail_with = "n3 derivation root not bound to the disclosed derived row")]
fn n3_rejects_root_mismatch() {
    let (l50, _, _) = signed_int_encoding(false, [53, 48]);
    let (l10, _, _) = signed_int_encoding(false, [49, 48]);
    let (l20, _, _) = signed_int_encoding(false, [50, 48]);
    let (enc, counts, commitments) = n3_graph(l50, l10);
    let (pl, cl, pb, pk, pko, pv, ck, cko, cv) = n3_rules(l20);
    let rules_root = n3_rules_root(pl, cl, pb, pk, pko, pv, ck, cko, cv);

    let node_is_leaf: [bool; 4] = [true, true, false, false];
    let node_rule: [u32; 4] = [0, 0, 0, 0];
    let node_concl: [u32; 4] = [0, 0, 0, 0];
    let node_subst: [[Field; 3]; 4] =
        [[0, 0, 0], [0, 0, 0], [N3_X, N3_ACME, N3_NL], [0, 0, 0]];
    let node_out: [[Field; 3]; 4] = [
        [N3_X, N3_WORKS_AT, N3_ACME],
        [N3_ACME, N3_LOCATED_IN, N3_NL],
        [N3_X, N3_BASED_IN, N3_NL],
        [0, 0, 0],
    ];
    // The proof derives (X basedIn NL) but claims (X basedIn ACME).
    n3_derivation_check::<1, 4, 2, 2, 1, 4, 3, 0>(
        commitments,
        rules_root,
        [N3_X, N3_BASED_IN, N3_ACME],
        counts,
        enc,
        2,
        pl,
        cl,
        pb,
        pk,
        pko,
        pv,
        ck,
        cko,
        cv,
        3,
        node_is_leaf,
        node_rule,
        node_concl,
        node_subst,
        node_out,
        [],
        [],
    );
}

// One calculation of a rule with all three premise atoms, over two hidden numbers of
// any length:
//   { ?x price ?a . ?x amount ?b . <op> } => { ?x total ?c }
// where <op> is `(?a ?b) math:sum ?c` and so on, or, for a comparison, `?a math:lessThan
// ?b`, whose conclusion is { ?x holds yes }. `out` is the number that the prover claims.
global N3_PRICE: Field = 81;
global N3_AMOUNT: Field = 82;
global N3_TOTAL: Field = 83;

fn n3_int(neg: bool, mag: u64) -> Field {
    h2(
        TYPE_CODE_LITERAL,
        crate::blake3_literal::integer_literal_hs(mag, neg),
    )
}

fn n3_calculate(op: u32, a: (bool, u64), b: (bool, u64), out: (bool, u64)) {
    let ta = n3_int(a.0, a.1);
    let tb = n3_int(b.0, b.1);
    let tc = n3_int(out.0, out.1);
    n3_calculate_terms(op, [ta, tb, tc], [a.0, b.0, out.0], [a.1, b.1, out.1]);
}

fn n3_calculate_terms(op: u32, terms: [Field; 3], neg: [bool; 3], mag: [u64; 3]) {
    let compares = (op != BUILTIN_SUM) & (op != BUILTIN_DIFFERENCE) & (op != BUILTIN_PRODUCT);
    let enc = [[[N3_X, N3_PRICE, terms[0]], [N3_X, N3_AMOUNT, terms[1]]]];
    let commitments =
        [commit_fold(enc[0].map(|row: [Field; 3]| h3(row[0], row[1], row[2])), 2)];
    // Variables: 0 = ?x, 1 = ?a, 2 = ?b, 3 = ?c.
    let var = [SLOT_VAR; 3];
    let fact = [SLOT_VAR, SLOT_CONST, SLOT_VAR];
    let prem_builtin = [[BUILTIN_NONE, BUILTIN_NONE, op]];
    let prem_kind = [[fact, fact, if compares { fact } else { var }]];
    let prem_konst = [[[0, N3_PRICE, 0], [0, N3_AMOUNT, 0], [0, 0, 0]]];
    let prem_var = [[[0, 0, 1], [0, 0, 2], if compares { [1, 0, 2] } else { [1, 2, 3] }]];
    let concl_kind = [[if compares { [SLOT_VAR, SLOT_CONST, SLOT_CONST] } else { fact }]];
    let concl_konst = [[[0, N3_TOTAL, if compares { N3_YES } else { 0 }]]];
    let concl_var = [[[0, 0, if compares { 0 } else { 3 }]]];
    let rules_root = commit_fold(
        [
            rule_leaf(
                3,
                1,
                prem_builtin[0],
                prem_kind[0],
                prem_konst[0],
                prem_var[0],
                concl_kind[0],
                concl_konst[0],
                concl_var[0],
            ),
        ],
        1,
    );
    let row = [N3_X, N3_TOTAL, if compares { N3_YES } else { terms[2] }];
    n3_derivation_check::<1, 2, 1, 3, 1, 3, 4, 3>(
        commitments,
        rules_root,
        row,
        [2],
        enc,
        1,
        [3],
        [1],
        prem_builtin,
        prem_kind,
        prem_konst,
        prem_var,
        concl_kind,
        concl_konst,
        concl_var,
        3,
        [true, true, false],
        [0; 3],
        [0; 3],
        [[0; 4], [0; 4], [N3_X, terms[0], terms[1], terms[2]]],
        [enc[0][0], enc[0][1], row],
        neg,
        mag,
    );
}

global N3_MAX: u64 = 0xffffffffffffffff;

#[test]
unconstrained fn n3_calculates_with_numbers_of_any_length() {
    let cases = [
        (BUILTIN_SUM, (false, 7), (false, 1234567), (false, 1234574)),
        (BUILTIN_SUM, (false, 7), (true, 10), (true, 3)),
        (BUILTIN_SUM, (false, 0), (false, N3_MAX), (false, N3_MAX)),
        (BUILTIN_DIFFERENCE, (false, 7), (false, 1000), (true, 993)),
        (BUILTIN_DIFFERENCE, (true, 7), (true, 1000), (false, 993)),
        (BUILTIN_PRODUCT, (true, 12), (false, 12345), (true, 148140)),
        (BUILTIN_PRODUCT, (true, 12), (true, 12345), (false, 148140)),
        (BUILTIN_PRODUCT, (true, 12), (false, 0), (false, 0)),
    ];
    for case in cases {
        n3_calculate(case.0, case.1, case.2, case.3);
    }
}

// Every comparison, on both sides of the bound and on it, across lengths and signs.
#[test]
unconstrained fn n3_compares_numbers_of_any_length() {
    let none = (false, 0);
    let cases = [
        (BUILTIN_GREATER_THAN, (false, 1000), (false, 7), none),
        (BUILTIN_GREATER_THAN, (true, 7), (true, 1000), none),
        (BUILTIN_LESS_THAN, (false, 7), (false, 1000), none),
        (BUILTIN_LESS_THAN, (true, 1000), (false, 7), none),
        (BUILTIN_NOT_GREATER_THAN, (false, 7), (false, 7), none),
        (BUILTIN_NOT_GREATER_THAN, (false, 7), (false, 8), none),
        (BUILTIN_NOT_LESS_THAN, (false, 7), (false, 7), none),
        (BUILTIN_NOT_LESS_THAN, (false, 8), (false, 7), none),
        (BUILTIN_EQUAL_TO, (true, 7), (true, 7), none),
    ];
    for case in cases {
        n3_calculate(case.0, case.1, case.2, case.3);
    }
}

#[test(should_fail_with = "math: comparison builtin does not hold")]
fn n3_greater_than_excludes_the_bound() {
    n3_calculate(BUILTIN_GREATER_THAN, (false, 7), (false, 7), (false, 0));
}

#[test(should_fail_with = "math: comparison builtin does not hold")]
fn n3_less_than_excludes_the_bound() {
    n3_calculate(BUILTIN_LESS_THAN, (false, 7), (false, 7), (false, 0));
}

#[test(should_fail_with = "math: comparison builtin does not hold")]
fn n3_not_greater_than_excludes_greater() {
    n3_calculate(BUILTIN_NOT_GREATER_THAN, (false, 8), (false, 7), (false, 0));
}

#[test(should_fail_with = "math: comparison builtin does not hold")]
fn n3_not_less_than_excludes_less() {
    n3_calculate(BUILTIN_NOT_LESS_THAN, (false, 7), (false, 8), (false, 0));
}

#[test(should_fail_with = "math: comparison builtin does not hold")]
fn n3_equal_to_compares_the_sign() {
    n3_calculate(BUILTIN_EQUAL_TO, (true, 7), (false, 7), (false, 0));
}

#[test(should_fail_with = "math:sum builtin does not hold")]
fn n3_rejects_a_wrong_sum() {
    n3_calculate(BUILTIN_SUM, (false, 7), (false, 8), (false, 16));
}

#[test(should_fail_with = "math:difference builtin does not hold")]
fn n3_rejects_a_difference_the_other_way_round() {
    n3_calculate(BUILTIN_DIFFERENCE, (false, 7), (false, 8), (false, 1));
}

#[test(should_fail_with = "math:product builtin does not hold")]
fn n3_rejects_a_product_with_the_wrong_sign() {
    n3_calculate(BUILTIN_PRODUCT, (true, 7), (false, 8), (false, 56));
}

// A sum that needs 65 bits has no proof: the nearest claim is the truncated one.
#[test(should_fail_with = "math:sum builtin does not hold")]
fn n3_rejects_a_sum_that_wraps_around() {
    n3_calculate(BUILTIN_SUM, (false, N3_MAX), (false, 1), (false, 0));
}

// "-0" would give the number zero a second term.
#[test(should_fail_with = "negative zero is not canonical")]
fn n3_rejects_negative_zero() {
    n3_calculate(BUILTIN_SUM, (false, 7), (true, 7), (true, 0));
}

// Each operand must be one of the numbers. Terms that are no canonical integer, such as an
// IRI, a string or "007", can't be calculated with.
#[test(should_fail_with = "builtin operand is not one of the witnessed numbers")]
fn n3_rejects_a_first_operand_that_is_no_number() {
    n3_calculate_terms(BUILTIN_SUM, [N3_ACME, n3_int(false, 8), n3_int(false, 8)], [false; 3], [0, 8, 8]);
}

#[test(should_fail_with = "builtin operand is not one of the witnessed numbers")]
fn n3_rejects_a_second_operand_that_is_no_number() {
    n3_calculate_terms(BUILTIN_SUM, [n3_int(false, 8), N3_ACME, n3_int(false, 8)], [false; 3], [8, 0, 8]);
}

#[test(should_fail_with = "builtin operand is not one of the witnessed numbers")]
fn n3_rejects_a_result_that_is_no_number() {
    n3_calculate_terms(BUILTIN_SUM, [n3_int(false, 8), n3_int(false, 0), N3_ACME], [false; 3], [8, 0, 8]);
}

// A derivation that holds, to change in one place. Rules, over the graph of `n3_graph`:
//   0: { ?x worksAt ?c . ?c locatedIn ?l } => { ?x basedIn ?l . ?l employs ?x }
//   1: { ?x salary ?s . ?s math:greaterThan 20 } => { ?x highEarner yes }
// The unused second conclusion of rule 1 is no valid atom. Nobody may look at it.
// The nodes: two facts, then rule 0 with its first conclusion (X basedIn NL).
global N3_EMPLOYS: Field = 77;

struct N3Case {
    commitments: [Field; 1],
    counts: [u32; 1],
    enc: [[[Field; 3]; 4]; 1],
    rule_count: u32,
    prem_len: [u32; 2],
    concl_len: [u32; 2],
    prem_builtin: [[u32; 2]; 2],
    prem_kind: [[[u32; 3]; 2]; 2],
    prem_konst: [[[Field; 3]; 2]; 2],
    prem_var: [[[u32; 3]; 2]; 2],
    concl_kind: [[[u32; 3]; 2]; 2],
    concl_konst: [[[Field; 3]; 2]; 2],
    concl_var: [[[u32; 3]; 2]; 2],
    node_count: u32,
    node_is_leaf: [bool; 4],
    node_rule: [u32; 4],
    node_concl: [u32; 4],
    node_subst: [[Field; 3]; 4],
    node_out: [[Field; 3]; 4],
}

impl N3Case {
    fn new() -> Self {
        let (enc, counts, commitments) = n3_graph(n3_int(false, 50), n3_int(false, 10));
        let fact = [SLOT_VAR, SLOT_CONST, SLOT_VAR];
        N3Case {
            commitments,
            counts,
            enc,
            rule_count: 2,
            prem_len: [2, 2],
            concl_len: [2, 1],
            prem_builtin: [[BUILTIN_NONE, BUILTIN_NONE], [BUILTIN_NONE, BUILTIN_GREATER_THAN]],
            prem_kind: [[fact, fact], [fact, [SLOT_VAR, SLOT_CONST, SLOT_CONST]]],
            prem_konst: [
                [[0, N3_WORKS_AT, 0], [0, N3_LOCATED_IN, 0]],
                [[0, N3_SALARY, 0], [0, 0, n3_int(false, 20)]],
            ],
            prem_var: [[[0, 0, 1], [1, 0, 2]], [[0, 0, 1], [1, 0, 0]]],
            concl_kind: [[fact, fact], [[SLOT_VAR, SLOT_CONST, SLOT_CONST], [9; 3]]],
            concl_konst: [
                [[0, N3_BASED_IN, 0], [0, N3_EMPLOYS, 0]],
                [[0, N3_HIGH_EARNER, N3_YES], [0; 3]],
            ],
            concl_var: [[[0, 0, 2], [2, 0, 0]], [[0; 3], [9; 3]]],
            node_count: 3,
            node_is_leaf: [true, true, false, false],
            node_rule: [0; 4],
            node_concl: [0; 4],
            node_subst: [[0; 3], [0; 3], [N3_X, N3_ACME, N3_NL], [0; 3]],
            node_out: [enc[0][0], enc[0][1], [N3_X, N3_BASED_IN, N3_NL], [0; 3]],
        }
    }

    // The nodes fire rule 1 instead: the salary of X, then (X highEarner yes).
    fn high_earner() -> Self {
        let mut case = N3Case::new();
        case.node_count = 2;
        case.node_is_leaf = [true, false, false, false];
        case.node_rule = [0, 1, 0, 0];
        case.node_subst[1] = [N3_X, n3_int(false, 50), 0];
        case.node_out = [case.enc[0][2], [N3_X, N3_HIGH_EARNER, N3_YES], [0; 3], [0; 3]];
        case
    }

    // The root is the conclusion of the last node, and the rules are committed as they are.
    fn check(self) {
        let leaves = [0, 1].map(|r| {
            rule_leaf(
                self.prem_len[r],
                self.concl_len[r],
                self.prem_builtin[r],
                self.prem_kind[r],
                self.prem_konst[r],
                self.prem_var[r],
                self.concl_kind[r],
                self.concl_konst[r],
                self.concl_var[r],
            )
        });
        // More than fit are refused, whatever the root.
        let last = if self.node_count <= 4 { self.node_count - 1 } else { 3 };
        let rules = if self.rule_count <= 2 { self.rule_count } else { 2 };
        n3_derivation_check::<1, 4, 2, 2, 2, 4, 3, 2>(
            self.commitments,
            commit_fold(leaves, rules),
            self.node_out[last],
            self.counts,
            self.enc,
            self.rule_count,
            self.prem_len,
            self.concl_len,
            self.prem_builtin,
            self.prem_kind,
            self.prem_konst,
            self.prem_var,
            self.concl_kind,
            self.concl_konst,
            self.concl_var,
            self.node_count,
            self.node_is_leaf,
            self.node_rule,
            self.node_concl,
            self.node_subst,
            self.node_out,
            [false; 2],
            [50, 20],
        );
    }
}

#[test]
fn n3_accepts_either_conclusion_of_a_rule() {
    N3Case::new().check();
    let mut case = N3Case::new();
    case.node_concl[2] = 1;
    case.node_out[2] = [N3_NL, N3_EMPLOYS, N3_X];
    case.check();
}

#[test]
fn n3_accepts_a_rule_with_unused_atoms() {
    N3Case::high_earner().check();
    // A rule with one premise. The comparison behind it is not part of the rule.
    let mut case = N3Case::high_earner();
    case.prem_len[1] = 1;
    case.prem_konst[1][1][2] = N3_GHOST;
    case.check();
}

// The middle slot of a comparison is no operand.
#[test]
fn n3_ignores_the_middle_slot_of_a_comparison() {
    let mut case = N3Case::high_earner();
    case.prem_kind[1][1][1] = SLOT_VAR;
    case.prem_var[1][1][1] = 2;
    case.check();
}

// FORGE: a rule in a slot behind the committed ones. The root says nothing about it.
#[test(should_fail_with = "node cites a rule outside the committed rule set")]
fn n3_rejects_a_rule_behind_the_committed_ones() {
    let mut case = N3Case::high_earner();
    case.rule_count = 1;
    case.check();
}

// FORGE: a node that is its own premise, by { ?x basedIn ?y } => { ?x basedIn ?y }.
#[test(should_fail_with = "n3 premise not grounded")]
fn n3_rejects_a_node_that_rests_on_itself() {
    let mut case = N3Case::new();
    case.prem_len[0] = 1;
    case.concl_len[0] = 1;
    case.prem_konst[0][0][1] = N3_BASED_IN;
    case.concl_var[0][0] = [0, 0, 1];
    case.node_subst[2] = [N3_X, N3_GHOST, N3_GHOST];
    case.node_out[2] = [N3_X, N3_BASED_IN, N3_GHOST];
    case.check();
}

// FORGE: two nodes that rest on each other, by { ?x basedIn ?y } => { ?y employs ?x } and
// the rule the other way round.
#[test(should_fail_with = "n3 premise not grounded")]
fn n3_rejects_two_nodes_that_rest_on_each_other() {
    let mut case = N3Case::new();
    let fact = [SLOT_VAR, SLOT_CONST, SLOT_VAR];
    case.prem_len = [1, 1];
    case.concl_len = [1, 1];
    case.prem_konst[0][0][1] = N3_BASED_IN;
    case.concl_konst[0][0][1] = N3_EMPLOYS;
    case.concl_var[0][0] = [1, 0, 0];
    case.prem_konst[1][0][1] = N3_EMPLOYS;
    case.concl_kind[1][0] = fact;
    case.concl_konst[1][0] = [0, N3_BASED_IN, 0];
    case.concl_var[1][0] = [1, 0, 0];
    case.node_count = 2;
    case.node_is_leaf = [false; 4];
    case.node_rule = [0, 1, 0, 0];
    case.node_subst[0] = [N3_X, N3_GHOST, 0];
    case.node_subst[1] = [N3_GHOST, N3_X, 0];
    case.node_out[0] = [N3_GHOST, N3_EMPLOYS, N3_X];
    case.node_out[1] = [N3_X, N3_BASED_IN, N3_GHOST];
    case.check();
}

// FORGE: a conclusion that the rule doesn't have. It is in the committed rule, behind the
// number of conclusions.
#[test(should_fail_with = "node selects a conclusion atom outside the rule")]
fn n3_rejects_a_conclusion_behind_those_of_the_rule() {
    let mut case = N3Case::new();
    case.concl_len[0] = 1;
    case.node_concl[2] = 1;
    case.node_out[2] = [N3_NL, N3_EMPLOYS, N3_X];
    case.check();
}

// FORGE: every premise holds, but the node claims another triple.
#[test(should_fail_with = "node conclusion is not the rule's conclusion under the substitution")]
fn n3_rejects_another_conclusion() {
    let mut case = N3Case::new();
    case.node_out[2] = [N3_X, N3_BASED_IN, N3_GHOST];
    case.check();
}

// FORGE: a fact that is in no committed graph, written into the witnessed one.
#[test(should_fail_with = "graph commitment mismatch")]
fn n3_rejects_a_changed_graph() {
    let mut case = N3Case::new();
    case.enc[0][3] = [N3_GHOST; 3];
    case.check();
}

#[test(should_fail_with = "graph size exceeds circuit bucket")]
fn n3_rejects_too_many_facts() {
    let mut case = N3Case::new();
    case.counts[0] = 5;
    case.check();
}

#[test(should_fail_with = "node_count exceeds circuit bucket")]
fn n3_rejects_too_many_nodes() {
    let mut case = N3Case::new();
    case.node_count = 5;
    case.check();
}

#[test(should_fail_with = "rule_count exceeds circuit bucket")]
fn n3_rejects_too_many_rules() {
    let mut case = N3Case::new();
    case.rule_count = 3;
    case.check();
}

#[test(should_fail_with = "empty rule set proves nothing")]
fn n3_rejects_an_empty_rule_set() {
    let mut case = N3Case::new();
    case.rule_count = 0;
    case.check();
}

// The shape of every committed rule, also of rule 1 here, which no node cites.
#[test(should_fail_with = "rule has an empty premise")]
fn n3_rejects_a_rule_without_premises() {
    let mut case = N3Case::new();
    case.prem_len[1] = 0;
    case.concl_kind[1][0] = [SLOT_CONST; 3];
    case.check();
}

#[test(should_fail_with = "rule has an empty conclusion")]
fn n3_rejects_a_rule_without_conclusions() {
    let mut case = N3Case::new();
    case.concl_len[1] = 0;
    case.check();
}

#[test(should_fail_with = "rule premise exceeds circuit bucket")]
fn n3_rejects_a_rule_with_too_many_premises() {
    let mut case = N3Case::new();
    case.prem_len[1] = 3;
    case.check();
}

#[test(should_fail_with = "rule conclusion exceeds circuit bucket")]
fn n3_rejects_a_rule_with_too_many_conclusions() {
    let mut case = N3Case::new();
    case.concl_len[0] = 3;
    case.check();
}

#[test(should_fail_with = "rule uses a builtin outside the whitelist")]
fn n3_rejects_an_unknown_builtin() {
    let mut case = N3Case::new();
    case.prem_builtin[1][1] = BUILTIN_MAX + 1;
    case.check();
}

#[test(should_fail_with = "unknown pattern slot kind")]
fn n3_rejects_an_unknown_kind_in_a_premise() {
    let mut case = N3Case::new();
    case.prem_kind[1][0][1] = 2;
    case.check();
}

#[test(should_fail_with = "unknown pattern slot kind")]
fn n3_rejects_an_unknown_kind_in_a_conclusion() {
    let mut case = N3Case::new();
    case.concl_kind[1][0][1] = 2;
    case.check();
}

#[test(should_fail_with = "variable index exceeds circuit bucket")]
fn n3_rejects_an_unknown_variable_in_a_premise() {
    let mut case = N3Case::new();
    case.prem_var[1][0][0] = 3;
    case.concl_kind[1][0] = [SLOT_CONST; 3];
    case.check();
}

#[test(should_fail_with = "variable index exceeds circuit bucket")]
fn n3_rejects_an_unknown_variable_in_a_conclusion() {
    let mut case = N3Case::new();
    case.concl_var[1][0][0] = 3;
    case.check();
}

// The substitution is the prover's choice. So a calculation may only read variables that an
// earlier premise binds. Variable 2 is bound by none here, variables 0 and 1 are.
fn n3_with_unbound_input(builtin: u32, slot: u32) {
    let mut case = N3Case::new();
    case.prem_builtin[1][1] = builtin;
    case.prem_kind[1][1] = [SLOT_VAR; 3];
    case.prem_var[1][1] = [1; 3];
    case.prem_var[1][1][slot] = 2;
    case.check();
}

#[test(should_fail_with = "builtin input variable is not bound by an earlier premise atom")]
fn n3_rejects_an_unbound_left_side_of_a_comparison() {
    n3_with_unbound_input(BUILTIN_EQUAL_TO, 0);
}

#[test(should_fail_with = "builtin input variable is not bound by an earlier premise atom")]
fn n3_rejects_an_unbound_right_side_of_a_comparison() {
    n3_with_unbound_input(BUILTIN_EQUAL_TO, 2);
}

#[test(should_fail_with = "builtin input variable is not bound by an earlier premise atom")]
fn n3_rejects_an_unbound_first_number_of_a_calculation() {
    n3_with_unbound_input(BUILTIN_SUM, 0);
}

#[test(should_fail_with = "builtin input variable is not bound by an earlier premise atom")]
fn n3_rejects_an_unbound_second_number_of_a_calculation() {
    n3_with_unbound_input(BUILTIN_PRODUCT, 1);
}
