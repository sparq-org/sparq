//! Per-triple-pattern scan proof (the v1 per-property circuit).
//!
//! Statement, for one BGP triple pattern over the union of `K` committed
//! graphs (plan S2.2/S2.4 with flat commitments -- the whole graph is
//! in-circuit, so membership is equality against witnessed slots and scan
//! completeness is a linear sweep; no Merkle machinery):
//!
//! 1. **Commitment recompute**: for every graph `g`, the witnessed per-slot
//!    term encodings `enc[g]` re-hash (leaf `h3`, then `commit_fold` over the
//!    first `counts[g]` leaves) to the PUBLIC commitment `commitments[g]`.
//! 1b. **Distinct-graph strict ordering** (plan S2.5, [OPUS-4.8]): the public
//!    per-graph commitment representatives are constrained STRICTLY INCREASING,
//!    `C(G_0) < C(G_1) < ... < C(G_{K-1})` (numeric `<` on the field
//!    representative). This forces the `K` committed graphs to be pairwise
//!    distinct and closes the DUPLICATE-INCLUSION / COUNT-forgery class: without
//!    it a prover could pass the SAME commitment twice (`[C(G), C(G)]`, or any
//!    out-of-order/equal pair) to forge a COUNT-style "I hold >=2 tickets" claim
//!    by including one credential twice at two block indices. The aggregate
//!    fragment that would consume such a claim is out of v1 scope, so the class
//!    is latent today, but the guard is cheap (`digits::assert_increasing` for
//!    each adjacent pair -- nothing for K=1) and lands BEFORE any aggregate/COUNT
//!    support so the class is never reachable. The host builder canonicalises the
//!    commitment order (and the matching per-graph witnesses) ascending; the
//!    verifier additionally rejects non-increasing commitments structurally
//!    (defence in depth, before any bb proof) so a witness-only manifest cannot
//!    smuggle a duplicate past this gate either.
//! 2. **Row soundness**: each of the `row_count` disclosed rows (term-encoding
//!    triples) matches the pattern's constant slots and occurs in some active
//!    slot of some graph.
//! 3. **Scan completeness**: every active slot that matches the pattern
//!    occurs among the disclosed rows -- the disclosed per-pattern match set
//!    is COMPLETE w.r.t. the union (the differentiator over soundness-only
//!    prior art; plan S1.1).
//!
//! `challenge` is a public input bound by the proof but unconstrained in the
//! relation: replay binding (plan S2.5, `binding: challenge`) is enforced by
//! the verifier checking the public-input bytes carry its fresh nonce.
//!
//! 4. **Per-graph source attribution** (audit #8, [OPUS-4.8]): the PUBLIC
//!    `attribution[g]` bit is constrained to be true **iff** graph `g` holds at
//!    least one active slot matching the pattern's constants -- i.e. iff graph
//!    `g` actually CONTRIBUTES a matched triple to this pattern's disclosed
//!    result. This is the exact per-pattern matched-graph set, surfaced as a
//!    public input so the verifier can byte-bind it (the audit #1 reconstruction
//!    carries it) and compare it against `manifest.attributions[pattern]`. The
//!    Q6 cross-graph-bnode-join obligation gate (`verify.rs`) then operates over
//!    a PROOF-BOUND attribution map instead of a prover-controlled JSON field: a
//!    prover whose pattern genuinely matches in two graphs can no longer declare
//!    `[[0],[0]]` to collapse them -- the bound `attribution[1] = true`
//!    contradicts the declared graph-0-only set and the verifier rejects.
//!
//! What this circuit does NOT prove (v1 deferrals, see
//! crates/sparq-zk-compose/README.md): issuer signatures over the commitments
//! are checked VERIFIER-SIDE (audit #3 -- `commitments[g]` is byte-bound into
//! these public inputs, and the verifier checks an issuer Schnorr signature
//! over each with the key in a disclosed key-set K; the in-circuit
//! undisclosed-key set-membership upgrade is the next step, see
//! `sparq_zk::sig`); join consistency across patterns is verifier-side over
//! disclosed rows, per the proof-vs-clear dispatch rule.

use crate::digits::assert_increasing;
use crate::graph::{commitment, place, places_in_use};
use crate::hashes::h3;

/// One BGP triple pattern, slot-wise: `is_const[s]` discloses whether slot
/// `s` (subject/predicate/object) is a constant; for constant slots
/// `const_enc[s]` is the term encoding the verifier recomputed from the
/// query text. Variable slots leave `const_enc[s] = 0` (unconstrained).
pub struct PatternSpec {
    pub is_const: [bool; 3],
    pub const_enc: [Field; 3],
}

/// The pattern with zero in the places of the variables.
struct Asked {
    is_const: [Field; 3],
    consts: [Field; 3],
}

impl Asked {
    fn new(pattern: PatternSpec) -> Self {
        let is_const = pattern.is_const.map(|c| c as Field);
        let mut consts = pattern.const_enc;
        for s in 0..3 {
            consts[s] = is_const[s] * consts[s];
        }
        Self { is_const, consts }
    }

    /// All zero if the triple matches, and only then.
    fn difference(self, triple: [Field; 3]) -> [Field; 3] {
        let mut difference = [0; 3];
        for s in 0..3 {
            difference[s] = self.is_const[s] * triple[s] - self.consts[s];
            std::as_witness(difference[s]);
        }
        difference
    }
}

/// What the prover says about one triple of a graph.
struct Triple {
    /// One if the triple is in use and matches, else zero.
    matches: Field,
    /// If it doesn't match: numbers that take its differences from the pattern to one.
    factors: [Field; 3],
}

unconstrained fn find_triple(difference: [Field; 3], used: Field) -> Triple {
    let mut triple = Triple { matches: used, factors: [0; 3] };
    for s in 0..3 {
        if (triple.matches == 1) & (difference[s] != 0) {
            triple.factors[s] = 1 / difference[s];
            triple.matches = 0;
        }
    }
    triple
}

/// If a triple is in use and matches, a row in use shows it. Gives its hash, and zero for any
/// other triple.
///
/// There is one choice for `matches`. If it is not zero, a row has the hash of this triple. The
/// row is in use, so it matches the pattern, and so does the triple. All differences are zero
/// then, and `matches` is `used`, which is one. If it is zero, the triple is out of use or has a
/// difference.
fn check_triple<let R: u32>(
    difference: [Field; 3],
    used: Field,
    leaf: Field,
    row_leaves: [Field; R],
    triple: Triple,
    row: Field,
) -> Field {
    let mut sum = 0;
    for s in 0..3 {
        sum += triple.factors[s] * difference[s];
    }
    assert(sum + triple.matches == used, "a triple that matches the pattern is left out");
    let found = triple.matches * leaf;
    std::as_witness(found);
    assert(
        triple.matches * row_leaves[place::<R>(row)] == found,
        "matching triple missing from disclosed rows",
    );
    found
}

unconstrained fn find_row<let M: u32>(found: [Field; M], leaf: Field) -> Field {
    let mut index = 0;
    for i in 0..M {
        if found[i] == leaf {
            index = i as Field;
        }
    }
    index
}

/// If the row is in use, `found` has its hash at `index`. A row out of use has the hash -1.
fn check_row<let M: u32>(found: [Field; M], used: Field, leaf: Field, index: Field) {
    assert(
        used * found[place::<M>(index)] == leaf + 1 - used,
        "disclosed row not in any committed graph",
    );
}

/// The generic scan relation; each `scan_k{K}_n{N}_r{R}` bin package is one
/// monomorphisation. See module docs for the statement.
///
/// `attribution[g]` (PUBLIC) is the per-graph source-attribution bit (audit #8):
/// it MUST equal "graph `g` holds an active slot matching the pattern", which
/// the relation enforces (step 4). The verifier byte-binds it (audit #1) and
/// checks `manifest.attributions[pattern]` is consistent with it.
///
/// `commitments` (PUBLIC) MUST be strictly increasing on the field
/// representative (`commitments[0] < commitments[1] < ...`, plan S2.5 step 1b):
/// the relation enforces it, forcing the `K` committed graphs pairwise distinct
/// and closing the duplicate-inclusion / COUNT-forgery class. The host builder
/// emits commitments (and the matching per-graph witnesses) in ascending order.
pub fn scan_check<let K: u32, let N: u32, let R: u32>(
    commitments: [Field; K],
    pattern: PatternSpec,
    rows: [[Field; 3]; R],
    row_count: Field,
    attribution: [bool; K],
    counts: [Field; K],
    enc: [[[Field; 3]; N]; K],
) {
    let asked = Asked::new(pattern);

    // 2a. Every row in use matches the pattern. From here on a row is its hash, and a row out
    // of use is -1, which is the hash of no known triple.
    let row_used = places_in_use::<R>(row_count);
    let mut row_leaves = [0; R];
    for j in 0..R {
        let difference = asked.difference(rows[j]);
        for s in 0..3 {
            assert(row_used[j] * difference[s] == 0, "disclosed row does not match the pattern");
        }
        row_leaves[j] = row_used[j] * (h3(rows[j][0], rows[j][1], rows[j][2]) + 1) - 1;
    }

    // The hash of each triple that matches, and zero for the others.
    let mut found: [Field; K * N] = [0; K * N];
    for g in 0..K {
        // 1. Commitment recompute (binds every active slot's encodings).
        let used = places_in_use::<N>(counts[g]);
        let leaves = enc[g].map(|t| h3(t[0], t[1], t[2]));
        assert(commitment(leaves, used, counts[g]) == commitments[g], "graph commitment mismatch");

        // 3. Scan completeness.
        let mut matches = 0;
        for i in 0..N {
            let difference = asked.difference(enc[g][i]);
            // Safety: `check_triple` accepts the right answer only.
            let hint = unsafe { find_triple(difference, used[i]) };
            // Safety: and so does it for the row.
            let row = unsafe { find_row(row_leaves, leaves[i]) };
            found[g * N + i] = check_triple(difference, used[i], leaves[i], row_leaves, hint, row);
            matches += hint.matches;
        }

        // 4. Per-graph source attribution (audit #8). The public bit says whether any triple of
        // this graph matches. A prover can't declare `false` for a graph that contributes (the
        // [[0],[0]] collapse-two-graphs lie of audit #8), nor claim a contribution that did not
        // happen.
        assert(
            attribution[g] == (matches != 0),
            "attribution does not match the proved source graphs",
        );
    }

    // 1b. Distinct-graph strict ordering (plan S2.5, [OPUS-4.8]).
    for g in 1..K {
        assert_increasing(commitments[g - 1], commitments[g]);
    }

    // 2b. Every row in use is a triple of a graph.
    for j in 0..R {
        // Safety: `check_row` accepts only a place that holds the row.
        let index = unsafe { find_row(found, row_leaves[j]) };
        check_row(found, row_used[j], row_leaves[j], index);
    }
}

fn is_p() -> Asked {
    Asked::new(
        PatternSpec { is_const: [false, true, false], const_enc: [77, 5, 77] },
    )
}

#[test]
fn only_constants_make_a_difference() {
    assert(is_p().difference([1, 5, 2]) == [0; 3]);
    assert(is_p().difference([1, 6, 2]) == [0, 1, 0]);
}

/// Four rows of which two are in use, as `scan_check` sees them.
global ROWS: [Field; 4] = [100, 200, -1, -1];

fn check(difference: [Field; 3], used: Field, leaf: Field, triple: Triple, row: Field) -> Field {
    check_triple(difference, used, leaf, ROWS, triple, row)
}

#[test]
fn a_triple_with_its_row_is_found() {
    let triple = Triple { matches: 1, factors: [0; 3] };
    assert(check([0; 3], 1, 200, triple, 1) == 200);
}

#[test]
fn a_triple_that_differs_needs_no_row() {
    for difference in [[2, 0, 0], [0, 4, 0], [0, 0, 8], [2, 4, 8]] {
        // Safety: a test.
        let triple = unsafe { find_triple(difference, 1) };
        assert(check(difference, 1, 300, triple, 0) == 0);
    }
}

#[test]
fn a_place_out_of_use_needs_no_row() {
    assert(check([0; 3], 0, 300, Triple { matches: 0, factors: [0; 3] }, 0) == 0);
}

#[test(should_fail_with = "a triple that matches the pattern is left out")]
fn a_match_that_the_prover_denies_is_refused() {
    let _ = check([0; 3], 1, 200, Triple { matches: 0, factors: [3, 4, 5] }, 1);
}

#[test(should_fail_with = "matching triple missing from disclosed rows")]
fn a_match_with_the_row_of_another_is_refused() {
    let _ = check([0; 3], 1, 200, Triple { matches: 1, factors: [0; 3] }, 0);
}

#[test(should_fail_with = "matching triple missing from disclosed rows")]
fn a_match_with_a_row_out_of_use_is_refused() {
    let _ = check([0; 3], 1, 200, Triple { matches: 1, factors: [0; 3] }, 2);
}

// Its row would have to match the pattern, and the prover has none.
#[test(should_fail_with = "matching triple missing from disclosed rows")]
fn a_triple_that_differs_is_no_match() {
    let _ = check([2, 0, 0], 1, 300, Triple { matches: 1, factors: [0; 3] }, 0);
}

#[test(should_fail_with = "matching triple missing from disclosed rows")]
fn a_place_out_of_use_is_no_match() {
    let _ = check(
        [2, 0, 0],
        0,
        300,
        Triple { matches: 1, factors: [-1 / 2, 0, 0] },
        0,
    );
}

// Half a match would count for the attribution.
#[test(should_fail_with = "a triple that matches the pattern is left out")]
fn a_part_of_a_match_is_refused() {
    let _ = check([0; 3], 1, 0, Triple { matches: 1 / 2, factors: [0; 3] }, 0);
}

#[test]
fn a_row_in_use_is_found() {
    check_row([0, 100, 0, 200], 1, 200, 3);
}

#[test]
fn a_row_out_of_use_is_nowhere() {
    check_row([0, 100, 0, 200], 0, -1, 3);
}

#[test(should_fail_with = "disclosed row not in any committed graph")]
fn a_row_at_another_place_is_refused() {
    check_row([0, 100, 0, 200], 1, 200, 1);
}

#[test(should_fail_with = "disclosed row not in any committed graph")]
fn a_row_of_no_match_is_refused() {
    check_row([0, 100, 0, 200], 1, 300, 0);
}
