// sq-py8h.4 — hidden-key endpoint DISTINCT (the gated sub-piece of the
// bounded property-path operator): collapse duplicate *secret* endpoint pairs.
//! Hidden-key endpoint **DISTINCT**: collapse duplicate *secret* endpoint pairs
//! `(?a, ?b)` into a set on shared keys and shared terms (design
//! `research/mpc-bounded-property-path-design.md` §2.5, §3 "the one genuinely gated
//! sub-piece", §6 step 4).
//!
//! ## What this is — and how it differs from the OR-fold dedup of sq-py8h.3
//!
//! The bounded property-path operator returns a *set* of endpoint pairs. Two
//! distinct dedup obligations arise, and they are NOT the same problem:
//!
//! 1. **Cross-length / cross-branch multiplicity** — one endpoint pair reached by a
//!    2-hop AND a 4-hop chain (or by two alternation branches). [`crate::hidden_path`]
//!    already collapses this by **OR-folding** the per-chain connected-bits per
//!    *disclosed* endpoint key (`endpoint_key` over the disclosed `Term`s). That is
//!    sound and shippable today and is the headline federation case (the endpoints
//!    are the disclosed result).
//!
//! 2. **Duplicate *secret* endpoint pairs** — the SAME pair arriving on several
//!    input rows where the endpoints are themselves PRIVATE keys (`?a`, `?b` are not
//!    disclosed global IRIs but secret-shared `F_p` values). Grouping by a disclosed
//!    term is impossible here — there is no disclosed key to group on — so collapsing
//!    the duplicates requires deciding key-equality **in MPC**. This module is that
//!    gated piece (it was blocked on the secure comparator `sq-rrz4` → degree
//!    reduction `sq-dvuc`, both now landed).
//!
//! ## The construction (design §2.5 / §3)
//!
//! Each of the `N` input rows has a private composite key `(a_key, b_key)` (any canonical
//! [`Fp`] values) and two private endpoint terms.
//!
//! 1. **Share.** The holder packs the two terms into limbs of one uniform width, as the
//!    output stage does, and shares the bits of both keys and every limb. From here on the
//!    parties work on shares only, and nothing is opened before step 4.
//! 2. **Sort by the key.** The rows go through a [`crate::oblivious::SortingNetwork`], whose
//!    compare-exchanges depend on `N` only. Each one compares two keys on their shared bits
//!    and moves key and terms together by an arithmetic conditional swap
//!    ([`crate::shared_table`]).
//! 3. **Mark the first row of each key.** Rows with equal keys are neighbours now. One shared
//!    equality test per neighbouring pair gives `keep = 1 - equal to the row before`.
//! 4. **Output.** The oblivious output stage ([`crate::oblivious_join`]) multiplies every limb
//!    by its row's keep-bit, so that a dropped row turns into a dummy, adds dummies up to the
//!    public bound `B`, shuffles the `B` slots and opens them.
//!
//! Rows with equal keys should carry the same terms. If they do not, one of them survives,
//! and which one is not specified.
//!
//! ## What is disclosed
//!
//! - **Public sizes:** the row count `N`, the bound `B` and the packed width of the terms.
//!   The width is that of the longest row unless the caller declares it
//!   ([`distinct_hidden_pairs_oblivious_with_widths`]).
//! - **The output, to all parties:** `B` slots in random order. The real slots show the
//!   distinct endpoint pairs, and therefore how many there are.
//!
//! The sequence of operations depends on the public sizes only. How often a pair is repeated,
//! and which rows were duplicates, stays shared. The keys are never opened.
//!
//! This crate simulates all parties in one process. That process reads the input keys and
//! terms to share them, so it must be trusted with them.
//!
//! ## Security tier (HONESTY — privacy-claims gate, cite sq-qhy4)
//!
//! Honest-majority, semi-honest ONLY — inherits the [`crate::shamir::ShamirBackend`]
//! / [`crate::compare`] / [`crate::oblivious_join`] model. Every comparison,
//! equality and conditional swap routes through
//! [`crate::shamir::degree_reduce_through`], whose reshare has no in-protocol
//! check that a deviating party reshared honestly, so this is **NOT** maliciously
//! secure (the same degree-`2t`-at-`n=2t+1` residual the rest of the backend
//! documents; sq-6d6g / sq-km34 IT-MAC is the named fix). External soundness
//! sign-off is pending (sq-qhy4).
//!
//! ## Cost (MODELLED — counted, not measured)
//!
//! The sort has `O(N log² N)` compare-exchanges. Each costs a comparison of two double-width
//! keys and one multiplication per key bit and per term limb, so long terms make the sort more
//! expensive as well as the output. The scan is `N − 1` equality tests, and the output is the
//! `B`-slot [`crate::oblivious_join`] cost. [`DistinctCost`] reports the counts.
//!
//! ## Randomness (sq-yyro, issue #6117)
//!
//! One [`crate::randomness::DistributedRandomness`] source covers the whole operator: the
//! input sharings, every multiplication and the output stage. A source that cannot share a
//! holder's own input (PRSS today) makes DISTINCT fail closed, also for an empty input when
//! `B > 0`.

use crate::compare::KEY_BITS;
use crate::field::Fp;
use crate::oblivious::SortingNetwork;
use crate::oblivious_join::{
    oblivious_set_output_shared_through, ObliviousOutput, OutputSlot, PayloadWidths, SharedRow,
    SlotPlan, MAX_SLOT_WORK,
};
use crate::partial::{HolderId, MpcError, PartialResult};
use crate::randomness::{require_source_matches, DistributedRandomness};
use crate::shamir::ShamirBackend;
use crate::shared_table::{constant, one_minus, Lane, Sharing, TableCircuit};
use oxrdf::{Term, Variable};

/// Reserved subject-end / object-end variable names the operator projects onto
/// (matching [`crate::hidden_path`]).
const SUBJECT_VAR: &str = "__pp_a";
const OBJECT_VAR: &str = "__pp_b";

/// Maximum number of input rows the DISTINCT will accept before refusing with a
/// [`MpcError::Protocol`]. The oblivious sort is `O(N log² N)` secure comparisons,
/// each a bit-decomposition + AND-tree, so an unbounded `N` is a CPU/round
/// denial-of-service on this surface. `N` is PUBLIC (the sort-network width is
/// public), so the guard is a closed-form check before any crypto runs. A protocol
/// guard, not a tuning knob.
pub const MAX_DISTINCT_ROWS: usize = 1 << 12; // 4096

/// One candidate endpoint pair for the trusted DISTINCT simulator. Both keys can
/// be any canonical [`Fp`] field element. The terms are the payload disclosed
/// when the pair survives DISTINCT.
/// `Debug` is hand-written: both keys are private, and both terms are disclosed
/// only if the pair survives the DISTINCT — a `Debug` rendering is not that
/// condition. All four fields are redacted; they stay public for the callers that
/// legitimately read them.
#[derive(Clone)]
pub struct SecretEndpointPair {
    /// The subject endpoint's private join key.
    pub a_key: Fp,
    /// The object endpoint's private join key.
    pub b_key: Fp,
    /// The subject endpoint's disclosed term (emitted iff this pair survives).
    pub a_term: Term,
    /// The object endpoint's disclosed term (emitted iff this pair survives).
    pub b_term: Term,
}

impl std::fmt::Debug for SecretEndpointPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretEndpointPair")
            .field("a_key", &"<redacted>")
            .field("b_key", &"<redacted>")
            .field("a_term", &"<redacted>")
            .field("b_term", &"<redacted>")
            .finish()
    }
}

/// MODELLED cost of one hidden-key DISTINCT (counted, never measured — the crate is
/// an in-process simulation). No hard-coded numbers: derived from `N` and `B`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DistinctCost {
    /// Input rows `N`.
    pub rows: usize,
    /// Compare-exchanges of the sort: one key comparison and one conditional swap of the
    /// whole row each.
    pub sort_compare_exchanges: usize,
    /// Adjacent-equality secure equalities (`N − 1`).
    pub adjacent_equalities: usize,
    /// The padded output bound `B` (slots revealed by the compaction).
    pub output_bound: usize,
}

/// Fail-closed parameter checks: `n >= 2t+1` (every multiplication needs the
/// degree-reduction headroom), `N` within [`MAX_DISTINCT_ROWS`],
/// and `bound >= N` (never truncate a distinct pair). All checks precede draws.
fn check_params(backend: &ShamirBackend, row_count: usize, bound: usize) -> Result<(), MpcError> {
    let t = backend.threshold();
    if backend.parties() < 2 * t + 1 {
        return Err(MpcError::Protocol(format!(
            "hidden-key DISTINCT needs n >= 2t+1 for the conditional-swap / compare degree \
             reduction (n={}, t={t})",
            backend.parties()
        )));
    }
    if row_count > MAX_DISTINCT_ROWS {
        return Err(MpcError::Protocol(format!(
            "hidden-key DISTINCT over N={row_count} rows exceeds the MAX_DISTINCT_ROWS cap of \
             {MAX_DISTINCT_ROWS} — refusing (the O(N log² N) oblivious sort would be a CPU/round \
             denial-of-service)"
        )));
    }
    // The guarantee is: BEFORE ANY DRAW OR ALLOCATION, not "first". The checks
    // above it are parameter and shape refusals that draw nothing and allocate
    // nothing, so they keep precedence deliberately; what matters is that no draw
    // and no `B`-sized allocation can precede this. The sort-and-scan draws per
    // comparison and the output stage materialises `B` slots.
    crate::oblivious_join::check_output_bound_cap(bound)?;
    if bound < row_count {
        return Err(MpcError::Protocol(format!(
            "hidden-key DISTINCT: padded bound B={bound} < row count {row_count} — would truncate \
             candidates and could drop a distinct pair"
        )));
    }
    Ok(())
}

/// Shared bits of a composite key.
const PAIR_KEY_BITS: usize = 2 * KEY_BITS;

/// Refuse a sort that would move more shared elements than [`MAX_SLOT_WORK`]. Every factor
/// is a public size. The output stage has its own budget, but its work does not grow with the
/// sort's.
fn check_sort_work(
    compare_exchanges: usize,
    limbs: usize,
    parties: usize,
    threshold: usize,
) -> Result<(), MpcError> {
    let row = (PAIR_KEY_BITS as u64).checked_add(limbs as u64);
    let work = [compare_exchanges, parties, 2 * threshold + 1]
        .iter()
        .try_fold(row, |work, &factor| {
            work.map(|w| w.checked_mul(factor as u64))
        });
    match work.flatten() {
        Some(work) if work <= MAX_SLOT_WORK => Ok(()),
        _ => Err(MpcError::Protocol(format!(
            "hidden-key DISTINCT: sorting with {compare_exchanges} compare-exchanges of rows of \
             {PAIR_KEY_BITS} key bits and {limbs} term limbs among {parties} parties exceeds the \
             MAX_SLOT_WORK budget of {MAX_SLOT_WORK} — refusing before any sharing"
        ))),
    }
}

/// Sort lanes by the number in their first `key_width` bits and return, for each sorted lane,
/// a shared bit that is 1 on the first lane of every key. Opens nothing.
fn sort_and_mark_first(
    circuit: &mut TableCircuit<'_>,
    lanes: &mut [Lane],
    key_width: usize,
) -> Result<Vec<Sharing>, MpcError> {
    circuit.sort_lanes(lanes, key_width)?;
    let neighbours: Vec<(&[Sharing], &[Sharing])> = lanes
        .windows(2)
        .map(|w| (&w[0][..key_width], &w[1][..key_width]))
        .collect();
    let repeats = circuit.equal(&neighbours)?;
    let first = (!lanes.is_empty()).then(|| constant(circuit.n, Fp::one()));
    Ok(first
        .into_iter()
        .chain(repeats.iter().map(|r| one_minus(r)))
        .collect())
}

/// Steps 1 to 3 of the module docs: share the rows, sort them and mark the first of each key.
/// `plan` packs row `i`'s two terms.
fn sorted_distinct_rows(
    circuit: &mut TableCircuit<'_>,
    pairs: &[SecretEndpointPair],
    plan: &SlotPlan<'_>,
) -> Result<Vec<SharedRow>, MpcError> {
    let mut lanes = Vec::with_capacity(pairs.len());
    for (i, pair) in pairs.iter().enumerate() {
        // Lowest bit first, so the subject key comes last and decides first.
        let mut values: Vec<Fp> = [pair.b_key, pair.a_key]
            .iter()
            .flat_map(|key| (0..KEY_BITS).map(|k| Fp::new((key.value() >> k) & 1)))
            .collect();
        values.extend(plan.padded_slot_limbs(i)?);
        lanes.push(circuit.share_lane(&values)?);
    }
    let keep = sort_and_mark_first(circuit, &mut lanes, PAIR_KEY_BITS)?;
    Ok(lanes
        .into_iter()
        .zip(keep)
        .map(|(mut lane, keep)| SharedRow {
            limbs: lane.split_off(PAIR_KEY_BITS),
            keep,
        })
        .collect())
}

/// Evaluate the hidden-key endpoint **DISTINCT** over `pairs` and return the
/// disclosed distinct endpoint terms as a [`PartialResult`] with
/// `vars == [?__pp_a, ?__pp_b]` (real rows only, dummies filtered, in canonical
/// order). The simulator host must be trusted with the input keys and terms.
/// The public padded `bound` must cover `pairs.len()`.
///
/// See the module docs for the full construction and the (semi-honest,
/// honest-majority) security tier.
pub fn distinct_hidden_pairs(
    backend: &ShamirBackend,
    pairs: &[SecretEndpointPair],
    bound: usize,
) -> Result<PartialResult, MpcError> {
    let (slots, _cost) = distinct_hidden_pairs_slots(backend, pairs, bound)?;
    let mut rows: Vec<Vec<Option<Term>>> = slots
        .into_iter()
        .filter_map(|s| match s {
            OutputSlot::Row(p) => Some(p),
            OutputSlot::Dummy => None,
        })
        .collect();
    // Canonicalise the disclosed multiset so the result is order-independent (the
    // shuffle order is not load-bearing for the SET result).
    rows.sort_by(|a, b| format!("{a:?}").cmp(&format!("{b:?}")));
    Ok(PartialResult {
        holder: HolderId::new("federation"),
        vars: vec![
            Variable::new_unchecked(SUBJECT_VAR),
            Variable::new_unchecked(OBJECT_VAR),
        ],
        rows,
    })
}

/// Like [`distinct_hidden_pairs`] but returns the raw oblivious-output slots
/// (`B` shuffled slots) + the modelled [`DistinctCost`] — the transcript-level view
/// (witnesses that exactly `B` slots are revealed, L1 bounded to `B`).
pub fn distinct_hidden_pairs_slots(
    backend: &ShamirBackend,
    pairs: &[SecretEndpointPair],
    bound: usize,
) -> Result<(Vec<OutputSlot>, DistinctCost), MpcError> {
    distinct_hidden_pairs_slots_through(
        &mut backend.dealer(),
        backend,
        pairs,
        PayloadWidths::derived(2),
        bound,
    )
}

/// [`distinct_hidden_pairs_slots`] with all randomness drawn from `source`.
pub(crate) fn distinct_hidden_pairs_slots_through(
    source: &mut dyn DistributedRandomness,
    backend: &ShamirBackend,
    pairs: &[SecretEndpointPair],
    widths: PayloadWidths,
    bound: usize,
) -> Result<(Vec<OutputSlot>, DistinctCost), MpcError> {
    let ((slots, _), cost) = distinct_through(source, backend, pairs, widths, bound)?;
    Ok((slots, cost))
}

/// The whole operator on one [`DistributedRandomness`] source.
///
/// A source whose `(n, t)` differs from `backend`'s is
/// refused ([`require_source_matches`]); a source that cannot share a holder's own
/// input (PRSS today) makes the DISTINCT fail closed with that source's error.
fn distinct_through(
    source: &mut dyn DistributedRandomness,
    backend: &ShamirBackend,
    pairs: &[SecretEndpointPair],
    widths: PayloadWidths,
    bound: usize,
) -> Result<(ObliviousOutput, DistinctCost), MpcError> {
    // The output stage's PUBLIC-ONLY caps at THIS operator's entry, before a
    // candidate is built or a share drawn: the padded bound, the payload arity (2 —
    // the two endpoint terms), and — only if the caller
    // DECLARED the widths — the declared width, its limb count and the aggregate
    // slot work. A DERIVED width is a function of the candidates' own rows, so it
    // and its caps are decided at the stage, which is where this crate has always
    // decided them.
    crate::oblivious_join::check_output_entry_caps(
        &widths,
        bound,
        backend.parties(),
        backend.threshold(),
    )?;
    require_source_matches(source, backend)?;
    check_params(backend, pairs.len(), bound)?;

    // Pack the terms before the sort. The width is resolved over all input rows, duplicates
    // included, so it does not say which rows survive.
    let terms: Vec<[Option<Term>; 2]> = pairs
        .iter()
        .map(|p| [Some(p.a_term.clone()), Some(p.b_term.clone())])
        .collect();
    let widths = widths.resolve_rows(terms.iter().map(|row| &row[..]))?;
    let plan = SlotPlan::decide(
        terms.iter().map(|row| &row[..]).collect(),
        widths,
        bound,
        backend.parties(),
        backend.threshold(),
    )?;
    let compare_exchanges = SortingNetwork::try_new(pairs.len())?.gate_count();
    check_sort_work(
        compare_exchanges,
        plan.limb_capacity(),
        backend.parties(),
        backend.threshold(),
    )?;

    let rows = sorted_distinct_rows(&mut TableCircuit::through(source)?, pairs, &plan)?;
    let output = oblivious_set_output_shared_through(source, backend, rows, &plan, bound)?;
    let cost = DistinctCost {
        rows: pairs.len(),
        sort_compare_exchanges: compare_exchanges,
        adjacent_equalities: pairs.len().saturating_sub(1),
        output_bound: bound,
    };
    Ok((output, cost))
}

/// The raw oblivious output (`ObliviousOutput`-shaped: `B` slots + output cost), for
/// callers wiring this into the oblivious-output cost model.
///
/// Draws the sort-and-scan stage AND the output stage from ONE fresh dealer, so it
/// reveals exactly what [`distinct_hidden_pairs_slots`] reveals.
pub fn distinct_hidden_pairs_oblivious(
    backend: &ShamirBackend,
    pairs: &[SecretEndpointPair],
    bound: usize,
) -> Result<ObliviousOutput, MpcError> {
    distinct_oblivious_with(backend, pairs, PayloadWidths::derived(2), bound)
}

/// [`distinct_hidden_pairs_oblivious`] with the payload widths DECLARED rather
/// than derived from the pairs' own endpoint terms.
///
/// A declaration makes the padded per-slot width a public number independent of
/// the data, so the longest endpoint term's length is no longer observable in it or
/// in any cost that scales with it, and the width's own caps are decided at this
/// entry before anything is drawn. What a declaration exposes in its place is one
/// bit per run — whether some term did not fit, which is a refusal naming the
/// declared width and arity and nothing else. The payload arity of this operator is
/// fixed at 2 (the two endpoint terms), so only the per-term width is the caller's
/// to state.
pub fn distinct_hidden_pairs_oblivious_with_widths(
    backend: &ShamirBackend,
    pairs: &[SecretEndpointPair],
    term_bytes: usize,
    bound: usize,
) -> Result<ObliviousOutput, MpcError> {
    distinct_oblivious_with(
        backend,
        pairs,
        PayloadWidths::declare(2, term_bytes)?,
        bound,
    )
}

fn distinct_oblivious_with(
    backend: &ShamirBackend,
    pairs: &[SecretEndpointPair],
    widths: PayloadWidths,
    bound: usize,
) -> Result<ObliviousOutput, MpcError> {
    let (output, _) = distinct_through(&mut backend.dealer(), backend, pairs, widths, bound)?;
    Ok(output)
}

#[cfg(test)]
mod tests;
