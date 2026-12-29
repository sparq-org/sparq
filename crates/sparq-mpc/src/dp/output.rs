//! The output stage that releases a noised number of slots. See the parent module.

use super::ledger::BudgetLedger;
use super::noise::DpParams;
use super::padding::{self, BitProofCost};
use crate::field::Fp;
use crate::join::{BatchedHiddenInput, HiddenValueJoin};
use crate::oblivious::{SecretColumn, ShuffleCost};
use crate::oblivious_join::{
    self, Candidate, MatchBit, ObliviousOutputCost, PayloadWidths, RecipientOutputShares,
    MAX_OUTPUT_BOUND,
};
use crate::partial::{HolderId, MpcError, PartialResult};
use crate::randomness::{
    checked_oblivious_shuffle, checked_vss_own_input, require_source_matches, DistributedRandomness,
};
use crate::rng::SecureRng;
use crate::shamir::{self, ShamirBackend, Share};
use oxrdf::Variable;
use zeroize::Zeroizing;

/// The public plan of one release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DpRelease {
    /// The party that asks for the release, receives the rows and pays from its account.
    pub relying_party: HolderId,
    /// The privacy parameters of this release.
    pub params: DpParams,
    /// The payload widths, which must be declared ([`PayloadWidths::declare`]).
    pub widths: PayloadWidths,
    /// The public worst-case size `B`. The number of released slots never exceeds it.
    pub bound: usize,
}

/// The modelled cost of one release: counted, not measured.
///
/// Its numbers follow from the public plan and from the released size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DpOutputCost {
    /// The output stage over all `B` slots. It opens nothing.
    pub stage: ObliviousOutputCost,
    /// The number of slots that were released: the true size plus the padding, or `B` when that
    /// is smaller.
    pub released: usize,
    /// The padding slots that were shared: `2k` for each of the `t + 1` draws. They enter the
    /// second shuffle, if there is one.
    pub padding_slots: usize,
    /// The proofs that the padding bits are bits, or `None` when the entry point takes no source
    /// and so runs without them.
    pub bit_proofs: Option<BitProofCost>,
    /// The second shuffle, or `None` when all `B` slots were released.
    pub resize_shuffle: Option<ShuffleCost>,
    /// The values that the compute parties opened in the output stage: the noised size, and one
    /// bit for each slot of the second shuffle. The equality tests of a join and the openings of
    /// [`bit_proofs`](Self::bit_proofs) are not included.
    pub opens: usize,
}

/// Release the matching candidates to the relying party, padded with dummies to a noised size.
///
/// It takes the same candidates as [`oblivious_join::oblivious_set_output_to_recipient`], and
/// like there the relying party opens the slots with
/// [`RecipientOutputShares::reconstruct`]. The parent module says what the noise covers.
///
/// # Steps
///
/// 1. Check the public plan, then charge the account of the relying party.
/// 2. Run the output stage over all `B` slots. Each slot keeps a shared bit: 1 for a match.
/// 3. Each of `t + 1` parties draws its padding `v` and shares `2k` bits, of which `v` are 1.
/// 4. Open the sum of all bits. This is the noised size.
/// 5. If it is `B` or more, release all `B` slots.
/// 6. Otherwise add one dummy slot for each padding bit, shuffle everything together, open the
///    bits, and release the slots whose bit is 1. The shuffle hides which slots are padding.
///
/// # Refusals
///
/// Before the charge: fewer than three parties, widths that are derived from the data, a match
/// bit that was decided in the clear, a bound below the number of candidates, and a plan above
/// the size limits of the output stage. After the charge, and so at the expense of the budget:
/// a row that does not fit the widths, and any failure of the protocol.
pub fn dp_set_output_to_recipient(
    backend: &ShamirBackend,
    ledger: &mut BudgetLedger,
    candidates: &[Candidate],
    release: &DpRelease,
) -> Result<(RecipientOutputShares, DpOutputCost), MpcError> {
    set_output(None, backend, ledger, candidates, release)
}

/// [`dp_set_output_to_recipient`] with every sharing, mask and shuffle taken from `source`.
///
/// With [`crate::coin_toss::CoinTossRandomness`] no dealer takes part: each of the `t + 1` parties
/// shares its own padding, and the others check that its shares are consistent. The parent module
/// says who learns what, and what a party that deviates can do.
///
/// There is one more step after step 3: each of these parties proves that the values it shared
/// are bits. A proof that fails stops the release before the size is opened, and the error names
/// the party.
///
/// # Refusals
///
/// Those of [`dp_set_output_to_recipient`]. A source for another `(n, t)` than the backend's is
/// refused before the charge. A source that cannot share a party's own value, such as
/// [`crate::prss::PrssRandomness`], fails after the charge.
pub fn dp_set_output_to_recipient_through(
    source: &mut dyn DistributedRandomness,
    backend: &ShamirBackend,
    ledger: &mut BudgetLedger,
    candidates: &[Candidate],
    release: &DpRelease,
) -> Result<(RecipientOutputShares, DpOutputCost), MpcError> {
    set_output(Some(source), backend, ledger, candidates, release)
}

/// Without a `source`, the simulated dealer shares everything, and there are no bit proofs.
fn set_output(
    source: Option<&mut dyn DistributedRandomness>,
    backend: &ShamirBackend,
    ledger: &mut BudgetLedger,
    candidates: &[Candidate],
    release: &DpRelease,
) -> Result<(RecipientOutputShares, DpOutputCost), MpcError> {
    if candidates
        .iter()
        .any(|c| matches!(c.matched, MatchBit::Public(_)))
    {
        return Err(refusal(
            "a match bit was decided in the clear, so the true size is already known",
        ));
    }
    check_plan(backend, release, candidates.len())?;
    if let Some(source) = &source {
        require_source_matches(&**source, backend)?;
    }
    ledger.charge(&release.relying_party, &release.params)?;
    let padding = draw_padding(backend, &release.params);
    match source {
        Some(source) => release_through(source, backend, candidates, release, &padding, true),
        None => {
            let dealer = &mut backend.dealer();
            release_through(dealer, backend, candidates, release, &padding, false)
        }
    }
}

/// [`dp_set_output_to_recipient`], followed by the work of the relying party: open the slots, drop
/// the dummies and sort the rows. The result has the shape of
/// [`oblivious_join::oblivious_join_output`].
///
/// This is a convenience for the simulation, where one process plays all the parties. In a
/// deployment only the relying party may do the second part, because it reveals the true size.
pub fn dp_join_output(
    backend: &ShamirBackend,
    ledger: &mut BudgetLedger,
    candidates: &[Candidate],
    release: &DpRelease,
    out_vars: Vec<Variable>,
) -> Result<(PartialResult, DpOutputCost), MpcError> {
    check_columns(release, out_vars.len())?;
    let (shares, cost) = dp_set_output_to_recipient(backend, ledger, candidates, release)?;
    Ok((shares.reconstruct_partial_result(out_vars)?, cost))
}

/// [`dp_join_output`] with every sharing, mask and shuffle taken from `source`, as in
/// [`dp_set_output_to_recipient_through`].
pub fn dp_join_output_through(
    source: &mut dyn DistributedRandomness,
    backend: &ShamirBackend,
    ledger: &mut BudgetLedger,
    candidates: &[Candidate],
    release: &DpRelease,
    out_vars: Vec<Variable>,
) -> Result<(PartialResult, DpOutputCost), MpcError> {
    check_columns(release, out_vars.len())?;
    let (shares, cost) =
        dp_set_output_to_recipient_through(source, backend, ledger, candidates, release)?;
    Ok((shares.reconstruct_partial_result(out_vars)?, cost))
}

impl HiddenValueJoin {
    /// [`Self::fully_oblivious_batched_join`] with a noised output size. No match bit is opened,
    /// and the compute parties see the noised size in place of the true one. See [`crate::dp`]
    /// for the guarantee and its limits.
    ///
    /// The sensitivity in `release` must count the matches of all input rows that come from one
    /// record (see [`crate::dp`]). As with [`dp_join_output`], this includes the work of the
    /// relying party.
    pub fn dp_batched_join(
        &self,
        ledger: &mut BudgetLedger,
        left: &BatchedHiddenInput,
        right: &BatchedHiddenInput,
        release: &DpRelease,
    ) -> Result<(PartialResult, DpOutputCost), MpcError> {
        self.dp_join(None, ledger, left, right, release)
    }

    /// [`Self::dp_batched_join`] with every sharing, mask and shuffle taken from `source`, the
    /// equality tests included. See [`dp_set_output_to_recipient_through`].
    pub fn dp_batched_join_through(
        &self,
        source: &mut dyn DistributedRandomness,
        ledger: &mut BudgetLedger,
        left: &BatchedHiddenInput,
        right: &BatchedHiddenInput,
        release: &DpRelease,
    ) -> Result<(PartialResult, DpOutputCost), MpcError> {
        self.dp_join(Some(source), ledger, left, right, release)
    }

    fn dp_join(
        &self,
        source: Option<&mut dyn DistributedRandomness>,
        ledger: &mut BudgetLedger,
        left: &BatchedHiddenInput,
        right: &BatchedHiddenInput,
        release: &DpRelease,
    ) -> Result<(PartialResult, DpOutputCost), MpcError> {
        let mut out_vars = left.payload_vars.clone();
        out_vars.extend(right.payload_vars.iter().cloned());
        check_columns(release, out_vars.len())?;
        let backend = self.backend();
        let candidates = self.preflight_candidate_bound(left, right, release.bound)?;
        check_plan(backend, release, candidates)?;
        if let Some(source) = &source {
            require_source_matches(&**source, backend)?;
        }
        // Charged here and not after the comparisons, so that an empty budget costs nothing.
        ledger.charge(&release.relying_party, &release.params)?;
        let padding = draw_padding(backend, &release.params);
        let proved = source.is_some();
        let mut dealer = None;
        let source = match source {
            Some(source) => source,
            None => dealer.insert(backend.dealer()) as &mut dyn DistributedRandomness,
        };
        let candidates = self.fully_oblivious_candidates(source, left, right)?;
        let (shares, cost) =
            release_through(source, backend, &candidates, release, &padding, proved)?;
        Ok((shares.reconstruct_partial_result(out_vars)?, cost))
    }
}

fn refusal(why: &str) -> MpcError {
    MpcError::Protocol(format!("noised output size: {why}"))
}

fn check_columns(release: &DpRelease, columns: usize) -> Result<(), MpcError> {
    if release.widths.arity() != columns {
        return Err(refusal(&format!(
            "the plan declares {} columns, but the result has {columns}",
            release.widths.arity()
        )));
    }
    Ok(())
}

/// The padding slots of one release: `2k` for each of the `t + 1` draws.
fn padding_slots(backend: &ShamirBackend, params: &DpParams) -> usize {
    // The shift is at most MAX_NOISE_SHIFT = 2^16.
    let one_draw = 2 * params.shift() as usize;
    one_draw.saturating_mul(backend.threshold() + 1)
}

/// Every check that needs only public numbers.
fn check_plan(
    backend: &ShamirBackend,
    release: &DpRelease,
    candidates: usize,
) -> Result<(), MpcError> {
    let (n, t) = (backend.parties(), backend.threshold());
    if t == 0 {
        return Err(refusal(
            "it needs at least three parties, because a party must not know all of the padding",
        ));
    }
    if release.widths.declared_term_bytes().is_none() {
        return Err(refusal(
            "the payload widths must be declared, because a derived width depends on the data",
        ));
    }
    oblivious_join::check_output_entry_caps(&release.widths, release.bound, n, t)?;
    oblivious_join::check_output_bound(release.bound, candidates)?;
    let slots = release
        .bound
        .saturating_add(padding_slots(backend, &release.params));
    if slots > MAX_OUTPUT_BOUND {
        return Err(refusal(&format!(
            "the bound {} and the padding need {slots} slots, above MAX_OUTPUT_BOUND = \
             {MAX_OUTPUT_BOUND}",
            release.bound
        )));
    }
    // The second shuffle carries one more element in each slot, the bit that is opened.
    let limbs = release
        .widths
        .resolve_rows(std::iter::empty())?
        .limb_capacity()
        .unwrap_or(0);
    oblivious_join::check_slot_work_budget(slots, limbs + 1, n, t)
}

/// One draw for each of `t + 1` parties, each from a generator of its own.
fn draw_padding(backend: &ShamirBackend, params: &DpParams) -> Zeroizing<Vec<u64>> {
    Zeroizing::new(
        (0..=backend.threshold())
            .map(|_| params.sample_padding(&mut SecureRng::from_os()))
            .collect(),
    )
}

/// The bits that one party shares: `2k` of them, and `draw` of these are 1.
fn padding_bits_of(draw: u64, params: &DpParams) -> Zeroizing<Vec<Fp>> {
    let slots = 0..2 * params.shift();
    Zeroizing::new(slots.map(|i| Fp::new(u64::from(i < draw))).collect())
}

/// The size to release, from the noised size and the public bound.
pub(super) fn released_size(noised: u64, bound: usize) -> usize {
    usize::try_from(noised).map_or(bound, |noised| noised.min(bound))
}

/// One slot as `n` shares of its tag and `n` shares of each limb.
type SlotShares = (Vec<Share>, Vec<Vec<Share>>);

/// Steps 2 to 6 of [`dp_set_output_to_recipient`]. The caller has checked the plan and charged
/// the budget. `padding` holds one draw for each of the `t + 1` parties, and `proved` says whether
/// they prove that their padding bits are bits.
fn release_through(
    source: &mut dyn DistributedRandomness,
    backend: &ShamirBackend,
    candidates: &[Candidate],
    release: &DpRelease,
    padding: &[u64],
    proved: bool,
) -> Result<(RecipientOutputShares, DpOutputCost), MpcError> {
    let (n, t) = (backend.parties(), backend.threshold());
    require_source_matches(source, backend)?;
    let (tags, limbs, dummy_block, mut stage) = oblivious_join::output_stage_shuffled_through(
        source,
        backend,
        candidates,
        release.widths,
        release.bound,
    )?;
    // Nobody opens a tag before the relying party does.
    stage.opens = 0;

    let drawers: Vec<_> = padding
        .iter()
        .map(|&draw| padding_bits_of(draw, &release.params))
        .collect();
    let (padding_bits, bit_proofs) = if proved {
        let (bits, cost) = padding::share_proved_bits(source, &drawers)?;
        (bits, Some(cost))
    } else {
        let bits = drawers.iter().flat_map(|bits| bits.iter());
        let shared: Result<SecretColumn, _> = bits
            .map(|&bit| checked_vss_own_input(source, n, bit))
            .collect();
        (shared?, None)
    };

    // A tag is the match bit itself: 1 for a match and 0 for a dummy. The padding bits are fresh
    // sharings, so opening the sum shows nothing about the summands but their sum.
    let mut total = shamir::scale(&padding_bits[0], Fp::zero());
    for bit in tags.iter().chain(&padding_bits) {
        total = shamir::add_shares(&total, bit)?;
    }
    let noised = shamir::reconstruct_degree(&total, t)?.value();
    let released = released_size(noised, release.bound);

    let slots: Vec<SlotShares> = tags.into_iter().zip(limbs).collect();
    let padding_slots = padding_bits.len();
    let (slots, resize_shuffle, bits_opened) = if released == release.bound {
        (slots, None, 0)
    } else {
        let resized = resize(source, n, t, slots, &padding_bits, &dummy_block)?;
        // Both numbers come from the same bits. They differ only when the source or a share was
        // changed on the way.
        if resized.slots.len() != released {
            return Err(MpcError::Tampered {
                detail: "the opened slot bits do not add up to the opened size".into(),
                cheaters: Vec::new(),
            });
        }
        (resized.slots, Some(resized.shuffle), resized.kept.len())
    };
    let cost = DpOutputCost {
        stage,
        released,
        padding_slots,
        bit_proofs,
        resize_shuffle,
        opens: 1 + bits_opened,
    };
    let shares = RecipientOutputShares::from_shuffled_slots(
        release.relying_party.clone(),
        release.widths.arity(),
        t,
        slots,
        dummy_block,
    );
    Ok((shares, cost))
}

/// What [`resize`] returns.
struct Resized {
    /// The slots to release, in shuffled order.
    slots: Vec<SlotShares>,
    /// The bit that was opened for each shuffled slot. The compute parties see this.
    kept: Vec<bool>,
    shuffle: ShuffleCost,
}

/// Shuffle the slots together with one dummy slot for each padding bit, open the bits, and keep
/// the slots whose bit is 1.
fn resize(
    source: &mut dyn DistributedRandomness,
    n: usize,
    t: usize,
    slots: Vec<SlotShares>,
    padding_bits: &[Vec<Share>],
    dummy_block: &[Fp],
) -> Result<Resized, MpcError> {
    let width = 2 + dummy_block.len();
    let mut column: SecretColumn = Vec::with_capacity(slots.len() + padding_bits.len());
    for (tag, limbs) in slots {
        let mut entry = tag.clone();
        entry.extend(tag);
        entry.extend(limbs.into_iter().flatten());
        column.push(entry);
    }
    // The tag and limbs of a dummy slot are public constants. The shuffle returns fresh sharings
    // of all elements, so afterwards they look like those of any other slot.
    let zero = shamir::scale(&padding_bits[0], Fp::zero());
    for bit in padding_bits {
        let mut entry = bit.clone();
        entry.extend(&zero);
        for &limb in dummy_block {
            entry.extend(shamir::add_constant(&zero, limb));
        }
        column.push(entry);
    }

    let (column, mut shuffle) = checked_oblivious_shuffle(source, column)?;
    // The model counts one element per slot. A switch moves all of them.
    shuffle.switches = shuffle.switches.saturating_mul(width);

    let mut kept = Vec::with_capacity(column.len());
    let mut slots = Vec::new();
    for entry in column {
        let mut elements = entry.chunks_exact(n).map(<[Share]>::to_vec);
        let (Some(bit), Some(tag)) = (elements.next(), elements.next()) else {
            return Err(refusal("a shuffled slot lost its bit or its tag"));
        };
        let bit = shamir::reconstruct_degree(&bit, t)?;
        if bit != Fp::zero() && bit != Fp::one() {
            return Err(MpcError::Tampered {
                detail: "an opened slot bit is neither 0 nor 1".into(),
                cheaters: Vec::new(),
            });
        }
        kept.push(bit == Fp::one());
        if bit == Fp::one() {
            slots.push((tag, elements.collect()));
        }
    }
    Ok(Resized {
        slots,
        kept,
        shuffle,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batched::RowBinding;
    use crate::coin_toss::CoinTossRandomness;
    use crate::dp::noise::draws;
    use crate::dp::Ratio;
    use crate::oblivious_join::{tag_opens, OutputSlot, MAX_PAYLOAD_TERM_BYTES};
    use crate::randomness::test_sources::{
        DrawCountingSource, ShuffleTampering, TamperingShuffleSource,
    };
    use crate::shamir::dealer_mints;
    use oxrdf::{Literal, Term};

    fn term(i: usize) -> Option<Term> {
        Some(Term::Literal(Literal::new_simple_literal(format!("r{i}"))))
    }

    fn party() -> HolderId {
        HolderId::new("relying")
    }

    fn release(bound: usize) -> DpRelease {
        // A small shift keeps the tests fast.
        let ratio = |a, b| Ratio::new(a, b).unwrap();
        DpRelease {
            relying_party: party(),
            params: DpParams::new(ratio(1, 1), ratio(1, 10), 1).unwrap(),
            widths: PayloadWidths::declare(1, 16).unwrap(),
            bound,
        }
    }

    fn ledger(releases: u128) -> BudgetLedger {
        let mut ledger = BudgetLedger::new();
        ledger
            .open_account(
                party(),
                Ratio::new(releases, 1).unwrap(),
                Ratio::new(releases, 10).unwrap(),
            )
            .unwrap();
        ledger
    }

    fn charged(ledger: &BudgetLedger) -> u64 {
        ledger.account(&party()).unwrap().releases()
    }

    /// `total` candidates with shared match bits. Every third one matches.
    fn candidates(backend: &ShamirBackend, total: usize) -> Vec<Candidate> {
        let mut dealer = backend.dealer();
        (0..total)
            .map(|i| Candidate {
                payload: vec![term(i)],
                matched: MatchBit::SecretShared(dealer.share(Fp::new(u64::from(i % 3 == 0)))),
            })
            .collect()
    }

    fn expected_rows(total: usize) -> Vec<Vec<Option<Term>>> {
        let mut rows: Vec<_> = (0..total).step_by(3).map(|i| vec![term(i)]).collect();
        rows.sort_by_key(|row| format!("{row:?}"));
        rows
    }

    fn rows_of(shares: &RecipientOutputShares) -> Vec<Vec<Option<Term>>> {
        shares
            .reconstruct_partial_result(vec![Variable::new_unchecked("x")])
            .unwrap()
            .rows
    }

    #[test]
    fn the_released_size_is_the_true_size_plus_all_draws_up_to_the_bound() {
        for n in [3usize, 5] {
            let backend = ShamirBackend::new_seeded(n, 7).unwrap();
            let bound = 24;
            let release = release(bound);
            let most = 2 * release.params.shift();
            let input = candidates(&backend, 12); // 4 matches
            for draws in [
                vec![0; n / 2 + 1],
                (0..=n as u64 / 2).collect(),
                vec![most; n / 2 + 1],
            ] {
                tag_opens::reset();
                let (shares, cost) = release_through(
                    &mut backend.dealer(),
                    &backend,
                    &input,
                    &release,
                    &draws,
                    false,
                )
                .unwrap();
                assert_eq!(tag_opens::count(), 0, "no compute party opens a tag");
                let wanted = (4 + draws.iter().sum::<u64>() as usize).min(bound);
                assert_eq!((shares.bound(), cost.released), (wanted, wanted));
                assert_eq!(cost.padding_slots, draws.len() * most as usize);
                assert_eq!(cost.resize_shuffle.is_none(), wanted == bound);
                assert_eq!(cost.stage.opens, 0);
                // One open for the size, and one for each slot of the second shuffle.
                let shuffled = cost.resize_shuffle.map_or(0, |s| s.items);
                assert_eq!(cost.opens, 1 + shuffled);
                if let Some(shuffle) = cost.resize_shuffle {
                    assert_eq!(shuffle.items, bound + cost.padding_slots);
                    // A network for `m` items has the sum of `ceil(log2 i)` switches, for `i` up
                    // to `m`. Each switch moves the bit, the tag and the limbs.
                    let log2 = |i: usize| i.next_power_of_two().trailing_zeros() as usize;
                    let network: usize = (1..=shuffle.items).map(log2).sum();
                    let width = 2 + shares.slots()[0].1.len();
                    assert_eq!(shuffle.switches, network * width);
                }
                let slots = shares.reconstruct().unwrap();
                assert_eq!(slots.len(), wanted);
                let dummies = slots.iter().filter(|s| **s == OutputSlot::Dummy).count();
                assert_eq!(dummies, wanted - 4);
                assert_eq!(rows_of(&shares), expected_rows(12));
            }
        }
    }

    #[test]
    fn a_large_padding_releases_the_bound_and_no_more() {
        let backend = ShamirBackend::new_seeded(3, 8).unwrap();
        let release = release(6);
        let most = 2 * release.params.shift();
        let input = candidates(&backend, 6);
        // One below the bound, at the bound, and above it. There are two matches.
        for (draws, wanted) in [([2, 1], 5), ([2, 2], 6), ([most, most], 6)] {
            let (shares, cost) = release_through(
                &mut backend.dealer(),
                &backend,
                &input,
                &release,
                &draws,
                false,
            )
            .unwrap();
            assert_eq!((shares.bound(), cost.released), (wanted, wanted));
            assert_eq!(cost.resize_shuffle.is_none(), wanted == 6);
            assert_eq!(rows_of(&shares), expected_rows(6));
        }
    }

    #[test]
    fn the_opened_bits_do_not_show_where_the_padding_is() {
        // 3 kept slots in front and 1 of 9 behind them. Without the shuffle, or with a biased one,
        // the opened bits show how many of the kept slots are real.
        let bits = |n: usize, ones: usize| (0..n).map(move |i| Fp::new(u64::from(i < ones)));
        let runs = 4000;
        let mut kept_at = [0u32; 12];
        for seed in 0..runs {
            let backend = ShamirBackend::new_seeded(3, seed).unwrap();
            let mut dealer = backend.dealer();
            let slots = bits(3, 3).map(|b| (dealer.share(b), vec![])).collect();
            let padding: Vec<_> = bits(9, 1).map(|b| dealer.share(b)).collect();
            let resized = resize(&mut dealer, 3, 1, slots, &padding, &[]).unwrap();
            assert_eq!(resized.slots.len(), 4);
            for (count, kept) in kept_at.iter_mut().zip(&resized.kept) {
                *count += u32::from(*kept);
            }
        }
        // Each position is kept in one third of the runs.
        for count in kept_at {
            assert!(count.abs_diff(runs as u32 / 3) < 160, "{kept_at:?}");
        }
    }

    #[test]
    fn released_padding_and_matches_get_fresh_shares() {
        // The dummy slots enter the shuffle as public constants. If they left it that way, the
        // shares alone would tell a dummy from a row.
        let backend = ShamirBackend::new_seeded(3, 11).unwrap();
        let release = release(24);
        let input = candidates(&backend, 12);
        let (shares, _) = release_through(
            &mut backend.dealer(),
            &backend,
            &input,
            &release,
            &[3, 4],
            false,
        )
        .unwrap();
        for (tag, limbs) in shares.slots() {
            for element in std::iter::once(tag).chain(limbs) {
                assert!(element.windows(2).any(|pair| pair[0].y != pair[1].y));
            }
        }
    }

    #[test]
    fn a_release_is_charged_and_an_empty_budget_stops_it_before_any_draw() {
        let backend = ShamirBackend::new_seeded(3, 9).unwrap();
        let input = candidates(&backend, 9);
        let (release, mut ledger) = (release(20), ledger(2));
        let vars = vec![Variable::new_unchecked("x")];
        for done in 1..=2 {
            draws::take();
            let (result, cost) =
                dp_join_output(&backend, &mut ledger, &input, &release, vars.clone()).unwrap();
            assert_eq!(result.rows, expected_rows(9));
            assert_eq!(result.holder, HolderId::new("federation"));
            assert!((3..=20).contains(&cost.released));
            assert_eq!((draws::take().len(), charged(&ledger)), (2, done));
        }
        draws::take();
        dealer_mints::reset();
        let refused = dp_join_output(&backend, &mut ledger, &input, &release, vars).unwrap_err();
        assert!(refused.to_string().contains("privacy budget"), "{refused}");
        assert_eq!((draws::take().len(), dealer_mints::count()), (0, 0));
        assert_eq!(charged(&ledger), 2);
    }

    #[test]
    fn a_release_that_fails_stays_charged() {
        let backend = ShamirBackend::new_seeded(3, 9).unwrap();
        let mut input = candidates(&backend, 3);
        let mut ledger = ledger(2);
        input[1].payload = vec![Some(Term::Literal(Literal::new_simple_literal(
            "longer than the declared width",
        )))];
        let err = dp_set_output_to_recipient(&backend, &mut ledger, &input, &release(8));
        assert!(err.is_err());
        assert_eq!(charged(&ledger), 1);
    }

    #[test]
    fn a_plan_that_cannot_keep_the_size_hidden_is_refused_free_of_charge() {
        let backend = ShamirBackend::new_seeded(3, 9).unwrap();
        let input = candidates(&backend, 6);
        let mut ledger = ledger(5);
        let mut refuse = |backend: &ShamirBackend, input: &[Candidate], plan: &DpRelease| {
            draws::take();
            let err = dp_set_output_to_recipient(backend, &mut ledger, input, plan).unwrap_err();
            assert_eq!((draws::take().len(), charged(&ledger)), (0, 0));
            err.to_string()
        };

        let mut public = input.clone();
        public[5].matched = MatchBit::Public(false);
        assert!(refuse(&backend, &public, &release(8)).contains("in the clear"));

        let mut derived = release(8);
        derived.widths = PayloadWidths::derived(1);
        assert!(refuse(&backend, &input, &derived).contains("must be declared"));

        let two = ShamirBackend::new_seeded(2, 9).unwrap();
        assert!(refuse(&two, &candidates(&two, 6), &release(8)).contains("three parties"));

        assert!(refuse(&backend, &input, &release(5)).contains("candidate count"));
        // The bound alone fits, but not together with the padding.
        let full = release(MAX_OUTPUT_BOUND);
        assert!(refuse(&backend, &input, &full).contains("above MAX_OUTPUT_BOUND"));
        // The work for the bound alone fits, but not together with the padding.
        let mut wide = release(6);
        wide.widths = PayloadWidths::declare(16, MAX_PAYLOAD_TERM_BYTES).unwrap();
        let (n, t) = (3, 1);
        oblivious_join::check_output_entry_caps(&wide.widths, wide.bound, n, t).unwrap();
        assert!(refuse(&backend, &input, &wide).contains("MAX_SLOT_WORK"));
    }

    #[test]
    fn a_column_mismatch_is_refused_free_of_charge() {
        let backend = ShamirBackend::new_seeded(3, 9).unwrap();
        let mut ledger = ledger(1);
        let input = candidates(&backend, 3);
        assert!(dp_join_output(&backend, &mut ledger, &input, &release(5), vec![]).is_err());
        assert_eq!(charged(&ledger), 0);
    }

    /// A join in which row 2 on the left matches two rows, so that the sensitivity is two, and its
    /// plan. The bound leaves room for all the padding of `n` parties, so no size is clamped.
    fn join_case(n: usize) -> (HiddenValueJoin, [BatchedHiddenInput; 2], DpRelease) {
        let side = |holder: &str, var: &str, keys: &[u64]| {
            let rows = keys.iter().enumerate();
            BatchedHiddenInput::new(
                HolderId::new(holder),
                vec![Variable::new_unchecked(var)],
                rows.map(|(i, k)| (Fp::new(*k), vec![term(i)])).collect(),
                RowBinding::Keyed(vec!["all".into(); keys.len()]),
            )
            .unwrap()
        };
        let mut plan = release(0);
        plan.widths = PayloadWidths::declare(2, 16).unwrap();
        let (epsilon, delta) = (plan.params.epsilon(), plan.params.delta());
        plan.params = DpParams::new(epsilon, delta, 2).unwrap();
        plan.bound = 9 + n.div_ceil(2) * 2 * plan.params.shift() as usize;
        (
            HiddenValueJoin::new(ShamirBackend::new_seeded(n, 10).unwrap()),
            [side("a", "x", &[1, 2, 3]), side("b", "y", &[2, 2, 9])],
            plan,
        )
    }

    #[test]
    fn the_hidden_key_join_adds_the_draw_of_every_party() {
        for (n, parties) in [(3usize, 2usize), (5, 3)] {
            let (join, [left, right], plan) = join_case(n);
            let (padded, _) = join.fully_oblivious_batched_join(&left, &right, 9).unwrap();
            let mut ledger = ledger(3);
            for _ in 0..3 {
                dealer_mints::reset();
                draws::take();
                let (noised, cost) = join
                    .dp_batched_join(&mut ledger, &left, &right, &plan)
                    .unwrap();
                assert_eq!(dealer_mints::count(), 1);
                assert_eq!(noised, padded);
                assert_eq!(noised.rows.len(), 2);
                let drawn = draws::take();
                assert_eq!(drawn.len(), parties);
                assert_eq!(cost.released as u64, 2 + drawn.iter().sum::<u64>());
                let slots = parties * 2 * plan.params.shift() as usize;
                assert_eq!(cost.padding_slots, slots);
            }

            dealer_mints::reset();
            assert!(join
                .dp_batched_join(&mut ledger, &left, &right, &plan)
                .is_err());
            assert_eq!((dealer_mints::count(), draws::take().len()), (0, 0));
            assert_eq!(charged(&ledger), 3);
        }
    }

    #[test]
    fn the_parties_do_not_share_a_draw() {
        // With independent draws, all 200 pairs are equal with probability below 2^-200.
        let backend = ShamirBackend::new_seeded(3, 10).unwrap();
        let params = release(0).params;
        let equal = |_: &i32| {
            let padding = draw_padding(&backend, &params);
            assert_eq!(draws::take(), *padding);
            padding[0] == padding[1]
        };
        assert!((0..200).filter(equal).count() < 200);
    }

    #[test]
    fn the_hidden_key_join_checks_its_plan_free_of_charge() {
        let mut ledger = ledger(5);
        let mut refuse = |n: usize, change: fn(&mut DpRelease)| {
            let (join, [left, right], mut plan) = join_case(n);
            change(&mut plan);
            dealer_mints::reset();
            draws::take();
            let err = join
                .dp_batched_join(&mut ledger, &left, &right, &plan)
                .unwrap_err();
            assert_eq!((dealer_mints::count(), draws::take().len()), (0, 0));
            assert_eq!(charged(&ledger), 0);
            err.to_string()
        };
        assert!(refuse(2, |_| ()).contains("three parties"));
        let derived = refuse(3, |plan| plan.widths = PayloadWidths::derived(2));
        assert!(derived.contains("must be declared"));
        let columns = refuse(3, |plan| {
            plan.widths = PayloadWidths::declare(1, 16).unwrap()
        });
        assert!(columns.contains("declares 1 columns"));
        assert!(refuse(3, |plan| plan.bound = 8).contains("candidate count"));
    }

    #[test]
    fn a_shared_bit_that_is_not_a_bit_stops_the_release() {
        let backend = ShamirBackend::new_seeded(3, 12).unwrap();
        let mut input = candidates(&backend, 6);
        input[0].matched = MatchBit::SecretShared(backend.dealer().share(Fp::new(2)));
        let err = release_through(
            &mut backend.dealer(),
            &backend,
            &input,
            &release(24),
            &[1, 1],
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("neither 0 nor 1"), "{err}");
    }

    #[test]
    fn a_source_that_loses_kept_slots_is_refused() {
        // Every element becomes 0 in both shuffles, so the opened size is the padding of three, but
        // no slot is kept.
        let backend = ShamirBackend::new_seeded(3, 13).unwrap();
        let tampering = ShuffleTampering::ResharePast {
            keep_prefix: 0,
            value: 0,
        };
        let mut source = TamperingShuffleSource::new(backend.dealer(), tampering);
        let input = candidates(&backend, 6);
        let err = release_through(&mut source, &backend, &input, &release(24), &[1, 2], false)
            .unwrap_err();
        assert!(err.to_string().contains("do not add up"), "{err}");
    }

    #[test]
    fn a_dealer_free_release_creates_no_dealer_and_adds_every_draw() {
        for n in [3usize, 5] {
            let (join, [left, right], mut plan) = join_case(n);
            plan.widths = PayloadWidths::declare(2, 5).unwrap();
            let (padded, _) = join.fully_oblivious_batched_join(&left, &right, 9).unwrap();
            let mut ledger = ledger(1);
            let mut source = CoinTossRandomness::new(n).unwrap();
            dealer_mints::reset();
            draws::take();
            let (noised, cost) = join
                .dp_batched_join_through(&mut source, &mut ledger, &left, &right, &plan)
                .unwrap();
            assert_eq!(dealer_mints::count(), 0);
            assert_eq!(noised, padded);
            let drawn = draws::take();
            assert_eq!(drawn.len(), n / 2 + 1);
            assert_eq!(cost.released as u64, 2 + drawn.iter().sum::<u64>());
            let proofs = cost.bit_proofs.unwrap();
            assert_eq!(proofs.sharings, cost.padding_slots + 2 * drawn.len());
            assert_eq!(proofs.opens, 1 + 2 * drawn.len());
            // An empty budget stops this variant too, before anything is drawn.
            let mut counting = DrawCountingSource::new(&mut source);
            let refused =
                join.dp_batched_join_through(&mut counting, &mut ledger, &left, &right, &plan);
            assert!(refused.unwrap_err().to_string().contains("privacy budget"));
            assert_eq!((counting.draws(), draws::take().len()), (0, 0));
        }
    }

    #[test]
    fn own_candidates_can_be_released_through_a_source() {
        let backend = ShamirBackend::new_seeded(3, 9).unwrap();
        let input = candidates(&backend, 6);
        let mut plan = release(14);
        plan.widths = PayloadWidths::declare(1, 6).unwrap();
        let mut ledger = ledger(2);
        let mut source = CoinTossRandomness::new(3).unwrap();
        let vars = vec![Variable::new_unchecked("x")];
        dealer_mints::reset();
        let (result, cost) =
            dp_join_output_through(&mut source, &backend, &mut ledger, &input, &plan, vars)
                .unwrap();
        assert_eq!(dealer_mints::count(), 0);
        assert_eq!(result.rows, expected_rows(6));
        assert!(cost.bit_proofs.is_some());
        assert_eq!(charged(&ledger), 1);
        // The entry point without a source stays as it was: no proofs.
        let (_, cost) = dp_set_output_to_recipient(&backend, &mut ledger, &input, &plan).unwrap();
        assert_eq!(cost.bit_proofs, None);
    }

    #[test]
    fn a_source_for_another_federation_is_refused_free_of_charge() {
        let (join, [left, right], plan) = join_case(3);
        let mut ledger = ledger(1);
        let mut other = CoinTossRandomness::new(5).unwrap();
        draws::take();
        let input = candidates(join.backend(), 6);
        let errors = [
            join.dp_batched_join_through(&mut other, &mut ledger, &left, &right, &plan)
                .map(|_| ()),
            dp_set_output_to_recipient_through(
                &mut other,
                join.backend(),
                &mut ledger,
                &input,
                &release(9),
            )
            .map(|_| ()),
        ];
        for error in errors {
            let error = error.unwrap_err().to_string();
            assert!(error.contains("the randomness source reports"), "{error}");
        }
        assert_eq!((charged(&ledger), draws::take().len()), (0, 0));
    }

    #[test]
    fn a_source_that_cannot_share_own_values_fails_after_the_charge() {
        let backend = ShamirBackend::new_seeded(3, 9).unwrap();
        let input = candidates(&backend, 3);
        let mut ledger = ledger(1);
        let mut prss = crate::prss::PrssRandomness::with_simulated_setup(3).unwrap();
        let plan = release(9);
        let result =
            dp_set_output_to_recipient_through(&mut prss, &backend, &mut ledger, &input, &plan);
        assert!(matches!(result, Err(MpcError::NotYetImplemented { .. })));
        assert_eq!(charged(&ledger), 1);
    }

    #[test]
    fn a_padding_value_that_is_not_a_bit_stops_the_release_before_the_size_is_opened() {
        // The sharing of the first padding bit is moved by 1. The bound is small enough that the
        // size would be clamped, so no slot bit would ever be opened.
        struct Wrong {
            inner: crate::shamir::ShamirDealer,
            shuffles: usize,
            shuffled: bool,
        }
        impl DistributedRandomness for Wrong {
            fn randomness_model(&self) -> crate::randomness::RandomnessModel {
                self.inner.randomness_model()
            }
            fn parties(&self) -> usize {
                self.inner.parties()
            }
            fn threshold(&self) -> usize {
                self.inner.threshold()
            }
            fn shared_mask(&mut self) -> Result<Vec<Share>, MpcError> {
                self.inner.shared_mask()
            }
            fn shared_nonzero_mask(&mut self) -> Result<Vec<Share>, MpcError> {
                self.inner.shared_nonzero_mask()
            }
            fn vss_own_input(&mut self, secret: Fp) -> Result<Vec<Share>, MpcError> {
                let shares = self.inner.vss_own_input(secret)?;
                if std::mem::take(&mut self.shuffled) {
                    // Every draw is at least 1 in this test, so the first bit is 1.
                    return Ok(shamir::add_constant(&shares, Fp::one()));
                }
                Ok(shares)
            }
            fn oblivious_shuffle(
                &mut self,
                col: SecretColumn,
            ) -> Result<(SecretColumn, ShuffleCost), MpcError> {
                self.shuffles += 1;
                self.shuffled = self.shuffles == 1;
                self.inner.oblivious_shuffle(col)
            }
        }
        let backend = ShamirBackend::new_seeded(3, 9).unwrap();
        let input = candidates(&backend, 3);
        let plan = release(3);
        let run = |proved| {
            let mut source = Wrong {
                inner: backend.dealer(),
                shuffles: 0,
                shuffled: false,
            };
            release_through(&mut source, &backend, &input, &plan, &[2, 2], proved)
        };
        // Without the proofs nobody notices.
        assert_eq!(run(false).unwrap().1.released, 3);
        match run(true) {
            Err(MpcError::Tampered { cheaters, .. }) => assert_eq!(cheaters, [1]),
            other => panic!("{:?}", other.map(|_| ())),
        }
    }
}
