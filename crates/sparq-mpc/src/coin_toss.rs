// #3532: joint randomness without a trusted dealer, for any number of parties. Design:
// research/mpc-distributed-randomness-design.md §2.2 / §4a.
//! A randomness source without a trusted dealer: every party contributes to every mask.
//!
//! [`CoinTossRandomness`] implements [`DistributedRandomness`]. To make a secret random
//! value, each of the `n` parties draws its own random number, shares it with the checked
//! sharing of the `vss` module, and each party adds the shares it received. The value is
//! `r = r_1 + … + r_n`, and nobody ever computes it.
//!
//! ## What the parties commit to
//!
//! The coin in the `coin` module is a public challenge made by committing to seeds and
//! revealing them. Here the numbers stay secret. Each owner commits to the pairwise
//! evaluations of its sharing and privately sends each receiver its row and salts.
//! Receivers broadcast verdicts in round two. For one to `t` complaints the owner
//! publishes those rows and salts in a third round. Everyone checks the answers.
//! An honest owner's complainants already know those rows. No separate commitment
//! to the contribution is needed, since the accepted rows fix it.
//!
//! ## What each property rests on
//!
//! At most `t = ⌊(n − 1)/2⌋` parties are corrupted. The rounds are synchronous with
//! private authenticated channels and authenticated broadcast. Each party has its
//! own ChaCha20 generator seeded by the operating system. Secrecy and consistency
//! of checked sharing also rely on SHA-256 as a random oracle for hiding and binding.
//!
//! | Property | Scope |
//! |---|---|
//! | Mask secrecy | One honest contribution randomises the sum. The rows seen by `t` parties are independent of it and the other commitments hide their openings. |
//! | Consistency | On acceptance, all honest receivers' shares lie on one polynomial even if the owner deviates. |
//! | Sharing abort | A missing or wrongly sized commitment list, more than `t` complaints or a missing or invalid answer names the owner. Every receiver withholding its verdict is named too. |
//! | Nonzero masks and a hidden permutation | These require parties to follow the protocol below. |
//!
//! One corrupted receiver can stop an honest owner's sharing by staying silent.
//! Its complaint alone leads to a checked answer. With `n = 2`, the threshold is
//! `t = 0`. Every share then equals the secret, and nothing is hidden.
//!
//! ## The nonzero test
//!
//! The equality test needs a mask `r ≠ 0` ([`crate::randomness`] explains why). No party can
//! look at `r`. The parties toss `r` and a second value `s`, multiply them, and open only
//! `u = r·s`. If `u ≠ 0` then `r ≠ 0`, and `u` says nothing more about `r`, because `s` is
//! uniform and used once. If `u = 0`, which has probability below `2/p`, both are
//! discarded. The open goes through [`crate::shamir::open_product`], which adds a random
//! sharing of zero, so that it shows `u` and not the product polynomial. That sharing takes
//! `t` more masks ([`DistributedRandomness::shared_zero_2t`]).
//!
//! The open trusts every party to send the right share. A party that does not can change
//! `u`, and so make a zero mask pass. It cannot choose `r`, which the toss fixes. It
//! can only force up to four new tosses, so a zero mask has probability at most about `5/p`.
//!
//! ## The shuffle
//!
//! Each of the parties `1..=t + 1` in turn chooses a random permutation, computes the control
//! bits of a Waksman network for it, and shares the bits. The network is then applied with
//! secret bits, at one multiplication for each switch and element. At least one of these
//! parties is honest, and its permutation alone makes the composition uniform and unknown to
//! the corrupted ones. Unlike the PRSS shuffle, the number of passes is `t + 1` and not `C(n, t)`.
//!
//! Every wire passes through a switch, and a switch adds a freshly shared number to each of
//! its two outputs, with opposite signs. So the new shares of each entry are independent of the
//! old ones, but the sum of one party's shares over the whole column does not change.
//!
//! Nothing checks that the shared bits are bits or that a party re-shares
//! the right number, so a deviating party can corrupt the column without being noticed.
//!
//! ## Status
//!
//! All parties run in one process. [`RandomnessModel::HonestMajorityCoinToss`] is not
//! `deployable()`, and [`DistributedRandomness::require_deployable`] refuses this source
//! like every other. There has been no external review (sq-qhy4).

use crate::field::Fp;
use crate::joint_mac::{Channel, HonestChannel};
use crate::oblivious::{SecretColumn, ShuffleCost, WaksmanNetwork};
use crate::partial::MpcError;
use crate::randomness::{require_canonical_sharing, DistributedRandomness, RandomnessModel};
use crate::rng::{MpcRng, SecureRng};
use crate::shamir::{
    add_shares, degree_reduce_through, mul_shares_raw, open_product, sub_shares, Share,
};
pub use crate::vss::MAX_VSS_PARTIES;
use crate::vss::{self, IdealWire, Owner, VssParams, Wire};
use std::collections::BTreeSet;

/// How often [`DistributedRandomness::shared_nonzero_mask`] draws again after a zero product
/// before it gives up. One redraw already has probability below `2/p` in an honest run.
const MAX_ZERO_REDRAWS: usize = 4;

/// Joint randomness from all `n` parties, and checked sharing of a holder's own input.
///
/// The module docs say what each method guarantees, and against whom.
///
/// ```
/// use sparq_mpc::coin_toss::CoinTossRandomness;
/// use sparq_mpc::randomness::DistributedRandomness;
/// use sparq_mpc::field::Fp;
///
/// let mut source = CoinTossRandomness::new(5).unwrap();
/// let shares = source.vss_own_input(Fp::new(42)).unwrap();
/// assert_eq!(sparq_mpc::reconstruct_strict(&shares, 2).unwrap(), Fp::new(42));
/// // No source is accepted for deployment.
/// assert!(source.require_deployable().is_err());
/// ```
///
/// Not `Clone`: a copy would issue the same masks again.
pub struct CoinTossRandomness {
    pub(crate) n: usize,
    pub(crate) t: usize,
    /// The generator of party `i` at index `i − 1`. A party contributes from its own only.
    pub(crate) parties: Vec<Box<dyn MpcRng>>,
    /// The generator of the holder that is sharing its own input. The trait does not say
    /// which party that is, so this stands in for the holder's local randomness.
    pub(crate) holder: Box<dyn MpcRng>,
    /// How many control bits one sharing carries.
    bits_at_once: usize,
    /// The channels of a session with MACs ([`crate::joint_mac`]). The methods of
    /// [`DistributedRandomness`] do not use them.
    pub(crate) channel: Box<dyn Channel>,
}

impl std::fmt::Debug for CoinTossRandomness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoinTossRandomness")
            .field("n", &self.n)
            .field("t", &self.t)
            .field("parties", &"<private generators>")
            .finish()
    }
}

/// One party's running sum of the shares it received in one toss.
struct TossParty {
    index: u64,
    sums: Vec<Fp>,
    contributors: BTreeSet<u64>,
}

impl TossParty {
    fn new(index: u64, count: usize) -> Self {
        TossParty {
            index,
            sums: vec![Fp::zero(); count],
            contributors: BTreeSet::new(),
        }
    }

    /// Add this party's shares of one accepted contribution.
    fn add(&mut self, contributor: u64, shares: &[Share]) -> Result<(), MpcError> {
        if shares.len() != self.sums.len()
            || shares.iter().any(|s| s.x != self.index)
            || !self.contributors.insert(contributor)
        {
            return Err(MpcError::Protocol(format!(
                "coin toss: party {} cannot add the contribution of party {contributor}",
                self.index
            )));
        }
        for (sum, share) in self.sums.iter_mut().zip(shares) {
            *sum = sum.add(share.y);
        }
        Ok(())
    }

    /// This party's shares of the masks, once every party has contributed.
    fn finish(self, n: usize) -> Result<Vec<Share>, MpcError> {
        if self.contributors.len() != n {
            return Err(MpcError::Protocol(format!(
                "coin toss: party {} has {} of {n} contributions",
                self.index,
                self.contributors.len()
            )));
        }
        Ok(self
            .sums
            .into_iter()
            .map(|y| Share { x: self.index, y })
            .collect())
    }
}

/// Toss `count` secret masks. `parties[i]` is the generator of party `i + 1`, and `wire(i)`
/// carries the messages of the sharing that party `i` owns.
///
/// Independent sharings can run in the same two rounds, with a third round for
/// answers to complaints. One rejected sharing stops the toss.
pub(crate) fn toss<'w>(
    count: usize,
    parties: &mut [Box<dyn MpcRng>],
    wire: &mut dyn FnMut(u64) -> Box<dyn Wire + 'w>,
) -> Result<Vec<Vec<Share>>, MpcError> {
    let n = parties.len();
    // Refuses a count that is too large before anything is allocated or drawn.
    VssParams::new(n, count, None)?;
    let mut receivers: Vec<TossParty> = (1..=n as u64).map(|i| TossParty::new(i, count)).collect();
    for (contributor, rng) in (1u64..).zip(parties.iter_mut()) {
        let params = VssParams::new(n, count, Some(contributor))?;
        let own = zeroize::Zeroizing::new((0..count).map(|_| rng.next_fp()).collect::<Vec<Fp>>());
        let owner = Owner::new(params, &own, rng.as_mut())?;
        let sharings = vss::run(&owner, wire(contributor).as_mut())?;
        for (i, receiver) in receivers.iter_mut().enumerate() {
            let mine: Vec<Share> = sharings.iter().map(|s| s[i]).collect();
            receiver.add(contributor, &mine)?;
        }
    }
    let mut masks: Vec<Vec<Share>> = vec![Vec::with_capacity(n); count];
    for receiver in receivers {
        for (mask, share) in masks.iter_mut().zip(receiver.finish(n)?) {
            mask.push(share);
        }
    }
    Ok(masks)
}

impl CoinTossRandomness {
    /// A source for `n` parties, each with its own generator seeded from the operating
    /// system. There is no setup. The threshold is `t = ⌊(n − 1)/2⌋`, as for
    /// [`crate::shamir::ShamirBackend`].
    ///
    /// # Errors
    ///
    /// [`MpcError::Protocol`] if `n < 2` or `n > `[`MAX_VSS_PARTIES`],
    /// which bounds the work of playing all parties in one process.
    pub fn new(n: usize) -> Result<Self, MpcError> {
        Self::with_generators(n, &mut |_| Box::new(SecureRng::from_os()))
    }

    /// A source with predictable numbers, for reproducible tests only. It hides nothing.
    #[cfg(any(test, feature = "insecure-test-rng"))]
    pub fn new_seeded(n: usize, seed: u64) -> Result<Self, MpcError> {
        // The multiplier keeps the streams of neighbouring seeds and parties apart.
        Self::with_generators(n, &mut |i| {
            Box::new(crate::rng::InsecureTestRng::new(seed.wrapping_add(
                (i as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03),
            )))
        })
    }

    /// `make(i)` for `i < n` is the generator of party `i + 1`, and `make(n)` the holder's.
    fn with_generators(
        n: usize,
        make: &mut dyn FnMut(usize) -> Box<dyn MpcRng>,
    ) -> Result<Self, MpcError> {
        VssParams::new(n, 1, None)?;
        Ok(CoinTossRandomness {
            n,
            t: (n - 1) / 2,
            parties: (0..n).map(&mut *make).collect(),
            holder: make(n),
            bits_at_once: VssParams::max_values(n),
            channel: Box::new(HonestChannel),
        })
    }

    /// `count` independent uniform secret masks from one toss. A batch takes two rounds
    /// without complaints, just like a single mask.
    ///
    /// # Errors
    ///
    /// [`MpcError::Protocol`] if `n² · count` is above `2^22`, before anything is drawn. This
    /// bounds the memory of playing all parties in one process.
    pub fn shared_masks(&mut self, count: usize) -> Result<Vec<Vec<Share>>, MpcError> {
        toss(count, &mut self.parties, &mut |_| Box::new(IdealWire))
    }

    /// One holder shares several of its own values in one checked sharing.
    ///
    /// If the check fails, all of them are rejected together with [`MpcError::Tampered`].
    /// The outside holder has no party number and is named only in the text when at
    /// fault. `cheaters` lists receivers that withheld their verdict. The number of
    /// values is limited as in [`Self::shared_masks`].
    pub fn share_own_inputs(&mut self, secrets: &[Fp]) -> Result<Vec<Vec<Share>>, MpcError> {
        let params = VssParams::new(self.n, secrets.len(), None)?;
        let owner = Owner::new(params, secrets, self.holder.as_mut())?;
        vss::run(&owner, &mut IdealWire)
    }

    /// Party `party` chooses a random permutation of `0..m`. Returns its control bits, which
    /// only this party knows.
    pub(crate) fn choose_control_bits(
        &mut self,
        party: usize,
        net: &WaksmanNetwork,
    ) -> Result<zeroize::Zeroizing<Vec<Fp>>, MpcError> {
        let perm = crate::prss::fisher_yates(self.parties[party - 1].as_mut(), net.width())?;
        let bits = net.route(&perm)?.into_iter();
        Ok(zeroize::Zeroizing::new(
            bits.map(|b| Fp::new(u64::from(b))).collect(),
        ))
    }

    /// Party `party` shares some of its control bits.
    fn share_control_bits(
        &mut self,
        party: usize,
        bits: &[Fp],
    ) -> Result<Vec<Vec<Share>>, MpcError> {
        let params = VssParams::new(self.n, bits.len(), Some(party as u64))?;
        let owner = Owner::new(params, bits, self.parties[party - 1].as_mut())?;
        vss::run(&owner, &mut IdealWire)
    }
}

impl DistributedRandomness for CoinTossRandomness {
    fn randomness_model(&self) -> RandomnessModel {
        RandomnessModel::HonestMajorityCoinToss
    }

    fn parties(&self) -> usize {
        self.n
    }

    fn threshold(&self) -> usize {
        self.t
    }

    /// A uniform mask that no `t` parties know, from one toss.
    fn shared_mask(&mut self) -> Result<Vec<Share>, MpcError> {
        self.shared_masks(1)?
            .pop()
            .ok_or_else(|| MpcError::Protocol("coin toss: no mask".into()))
    }

    /// A uniform nonzero mask. No party evaluates it: the parties open only its product with
    /// a second mask. See the module docs for what a deviating party can do.
    fn shared_nonzero_mask(&mut self) -> Result<Vec<Share>, MpcError> {
        for _ in 0..=MAX_ZERO_REDRAWS {
            let mut pair = self.shared_masks(2)?;
            let (Some(s), Some(r)) = (pair.pop(), pair.pop()) else {
                break;
            };
            if open_product(self, &r, &s)? != Fp::zero() {
                return Ok(r);
            }
        }
        Err(MpcError::Protocol(format!(
            "coin toss: the nonzero test failed {} times in a row; the parties' randomness is \
             not uniform",
            MAX_ZERO_REDRAWS + 1
        )))
    }

    /// The holder of `secret` shares it, and the parties check the sharing (module `vss`).
    /// The check is about the shares. It says nothing about the value.
    fn vss_own_input(&mut self, secret: Fp) -> Result<Vec<Share>, MpcError> {
        self.share_own_inputs(&[secret])?
            .pop()
            .ok_or_else(|| MpcError::Protocol("verifiable sharing: no sharing".into()))
    }

    /// `t + 1` passes through a Waksman network, each with the secret control bits of
    /// another party. For parties that follow the protocol; see the module docs.
    ///
    /// # Errors
    ///
    /// [`MpcError::Protocol`] if the column is wider than
    /// [`crate::oblivious::MAX_NETWORK_WIDTH`], or if an entry is not made of consistent
    /// degree-`≤ t` sharings on `x = 1..=n`, all entries having the same width. The degree
    /// check reads all shares, which only this simulation can do. All refusals come before
    /// anything is drawn.
    fn oblivious_shuffle(
        &mut self,
        mut col: SecretColumn,
    ) -> Result<(SecretColumn, ShuffleCost), MpcError> {
        crate::oblivious::check_network_width("coin-toss shuffle", col.len())?;
        crate::oblivious::require_shufflable_column(&col, self.n, self.t)?;
        for element in col.iter().flat_map(|e| e.chunks(self.n)) {
            require_canonical_sharing(element, self.n)?;
        }
        let m = col.len();
        if m <= 1 {
            // Nothing to permute, so the shares come back unchanged.
            return Ok((
                col,
                ShuffleCost {
                    items: m,
                    switches: 0,
                    depth_rounds: 0,
                    fresh_sharings: 0,
                },
            ));
        }
        let elements = col[0].len() / self.n;
        let net = WaksmanNetwork::try_new(m)?;
        let passes = self.t + 1;
        for party in 1..=passes {
            let bits = self.choose_control_bits(party, &net)?;
            // One sharing holds a limited number of values. Real parties run them side by side.
            let most = self.bits_at_once;
            for (switches, bits) in net.switches().chunks(most).zip(bits.chunks(most)) {
                let shared = self.share_control_bits(party, bits)?;
                for (switch, bit) in switches.iter().zip(&shared) {
                    for e in 0..elements {
                        let at = e * self.n..(e + 1) * self.n;
                        let (a, b) = (&col[switch.a][at.clone()], &col[switch.b][at.clone()]);
                        // d = bit·(b − a), so that (a + d, b − d) is (b, a) or (a, b).
                        let d = mul_shares_raw(bit, &sub_shares(b, a)?)?;
                        let d = degree_reduce_through(self, &d)?;
                        let (a, b) = (add_shares(a, &d)?, sub_shares(b, &d)?);
                        col[switch.a][at.clone()].copy_from_slice(&a);
                        col[switch.b][at].copy_from_slice(&b);
                    }
                }
            }
        }
        let one_pass = ShuffleCost::model(m, net.switch_count());
        Ok((
            col,
            ShuffleCost {
                items: m,
                switches: passes * one_pass.switches,
                depth_rounds: passes * one_pass.depth_rounds,
                // One for each element, as in `ShuffleCost::fresh_sharings`; the module docs say
                // in what sense they are fresh. At t = 0 a sharing has no random coefficient.
                fresh_sharings: if self.t == 0 { 0 } else { m * elements },
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::robust::reconstruct_strict;
    use crate::vss::exact::{matrix, rank, subsets, Deviation, Recorder, Scripted};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn open(shares: &[Share], n: usize) -> Fp {
        let xs: Vec<u64> = shares.iter().map(|s| s.x).collect();
        assert_eq!(xs, (1..=n as u64).collect::<Vec<_>>());
        reconstruct_strict(shares, (n - 1) / 2).unwrap()
    }

    fn scripted(values: &[Vec<Fp>]) -> Vec<Box<dyn MpcRng>> {
        values
            .iter()
            .map(|v| Box::new(Scripted(v.clone().into_iter())) as Box<dyn MpcRng>)
            .collect()
    }

    /// The mask is the sum of what the parties drew: each of them moves it.
    #[test]
    fn a_mask_is_the_sum_of_every_partys_number() {
        for n in 2..=7usize {
            let numbers: Vec<Vec<Fp>> = (0..n).map(|i| vec![Fp::new(1 << (4 * i))]).collect();
            let masks = toss(1, &mut scripted(&numbers), &mut |_| Box::new(IdealWire)).unwrap();
            let sum = (0..n).map(|i| 1u64 << (4 * i)).sum();
            assert_eq!(open(&masks[0], n), Fp::new(sum), "n = {n}");
        }
    }

    /// Given the row coefficients and field draws of `t` parties, `r` is uniform
    /// exactly when it is outside their linear span. This excludes salts and the
    /// hashes of unopened pairs, whose hiding is computational.
    #[test]
    fn t_parties_learn_nothing_about_a_mask() {
        for n in 3..=5usize {
            let t = (n - 1) / 2;
            // Party i draws its number and then the coefficients of its polynomial.
            let each = (t + 1) * (t + 2) / 2;
            for (size, hidden) in [(t, true), (t + 1, false)] {
                for coalition in subsets(n, size) {
                    let whole = matrix(n * each, |x| {
                        let draws: Vec<Vec<Fp>> = x.chunks(each).map(<[Fp]>::to_vec).collect();
                        let seen = Rc::new(RefCell::new(Vec::new()));
                        let masks = toss(1, &mut scripted(&draws), &mut |_| {
                            Box::new(Recorder {
                                corrupted: coalition.clone(),
                                seen: seen.clone(),
                            })
                        })
                        .unwrap();
                        let mut out = vec![open(&masks[0], n)];
                        out.extend(seen.borrow().iter());
                        for &i in &coalition {
                            out.extend(&draws[i as usize - 1]);
                        }
                        out
                    });
                    let known = whole[1..].to_vec();
                    assert_eq!(
                        rank(whole) == rank(known) + 1,
                        hidden,
                        "n = {n}, coalition {coalition:?}"
                    );
                }
            }
        }
    }

    /// One party that shares its number wrongly stops the whole toss, and only it is named. If
    /// it answers the complaint with the right row, the toss goes on with the same masks.
    #[test]
    fn a_wrong_contribution_is_repaired_or_stops_the_toss_by_name() {
        let toss_with = |deviation: Option<Deviation>| {
            let mut source = CoinTossRandomness::new_seeded(5, 1).unwrap();
            toss(2, &mut source.parties, &mut |i| match deviation {
                Some(d) if i == 4 => Box::new(d),
                _ => Box::new(IdealWire),
            })
        };
        let honest = toss_with(None).unwrap();
        assert_eq!(toss_with(Some(Deviation::NoRow(3))).unwrap(), honest);
        assert_eq!(toss_with(Some(Deviation::Complaint(3))).unwrap(), honest);
        for (deviation, name) in [
            (Deviation::NoAnswer(3), 4),
            (Deviation::WrongCommitment, 4),
            (Deviation::NoVerdict(3), 3),
        ] {
            match toss_with(Some(deviation)).unwrap_err() {
                MpcError::Tampered { cheaters, .. } => assert_eq!(cheaters, [name]),
                other => panic!("expected Tampered, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_party_counts_each_contribution_once_and_needs_all_of_them() {
        let share = |x| Share { x, y: Fp::one() };
        let mut party = TossParty::new(2, 1);
        party.add(1, &[share(2)]).unwrap();
        assert!(party.add(1, &[share(2)]).is_err(), "the same party twice");
        assert!(party.add(3, &[share(1)]).is_err(), "another party's share");
        assert!(party.add(3, &[]).is_err(), "too few values");
        assert!(party.finish(3).is_err(), "two parties are missing");
    }

    #[test]
    fn masks_are_fresh_consistent_and_independent_within_a_batch() {
        for n in [2, 3, 4, 5, 8] {
            let mut source = CoinTossRandomness::new(n).unwrap();
            let mut values: Vec<Fp> = source
                .shared_masks(3)
                .unwrap()
                .iter()
                .map(|m| open(m, n))
                .collect();
            values.push(open(&source.shared_mask().unwrap(), n));
            values.push(open(&source.shared_nonzero_mask().unwrap(), n));
            let distinct: BTreeSet<Fp> = values.iter().copied().collect();
            assert_eq!(distinct.len(), 5, "n = {n}");
        }
    }

    /// The nonzero test opens its product with a sharing of zero added: it uses exactly the
    /// randomness of the pair and of that sharing.
    #[test]
    fn the_nonzero_test_hides_its_product_polynomial() {
        for n in [3, 5] {
            let mut source = CoinTossRandomness::new_seeded(n, 3).unwrap();
            let mut twin = CoinTossRandomness::new_seeded(n, 3).unwrap();
            let r = source.shared_nonzero_mask().unwrap();
            assert_eq!(r, twin.shared_masks(2).unwrap()[0]);
            twin.shared_zero_2t().unwrap();
            assert_eq!(source.shared_mask(), twin.shared_mask(), "n = {n}");
        }
    }

    /// The test multiplies by a second value, and not by `r` itself: a zero second value
    /// discards a good `r`.
    #[test]
    fn the_nonzero_test_multiplies_by_an_independent_value() {
        /// Every party draws 1 for `r` and 0 for `s`, then follows its seed.
        struct OneThenZero(u8, crate::rng::InsecureTestRng);
        impl MpcRng for OneThenZero {
            fn next_u64(&mut self) -> u64 {
                self.0 = self.0.saturating_add(1);
                match self.0 {
                    1 => 1,
                    2 => 0,
                    _ => self.1.next_u64(),
                }
            }
        }
        let source = || {
            CoinTossRandomness::with_generators(5, &mut |i| {
                Box::new(OneThenZero(0, crate::rng::InsecureTestRng::new(i as u64)))
            })
            .unwrap()
        };
        let first = source().shared_masks(2).unwrap();
        assert_eq!(
            (open(&first[0], 5), open(&first[1], 5)),
            (Fp::new(5), Fp::zero())
        );
        let r = source().shared_nonzero_mask().unwrap();
        assert_ne!(open(&r, 5), Fp::new(5), "the first r was kept");
    }

    #[test]
    fn too_many_masks_are_refused_before_a_draw() {
        let mut source = CoinTossRandomness::new_seeded(5, 4).unwrap();
        let most = VssParams::max_values(5);
        for count in [usize::MAX, most + 1] {
            assert!(matches!(
                source.shared_masks(count),
                Err(MpcError::Protocol(_))
            ));
        }
        let mut twin = CoinTossRandomness::new_seeded(5, 4).unwrap();
        assert_eq!(source.shared_mask(), twin.shared_mask());
    }

    /// PRSS refuses ten parties; this source does not depend on `C(n, t)`.
    #[test]
    fn it_works_past_the_prss_limit() {
        let mut source = CoinTossRandomness::new(12).unwrap();
        assert_ne!(open(&source.shared_nonzero_mask().unwrap(), 12), Fp::zero());
        let shares = source.vss_own_input(Fp::new(77)).unwrap();
        assert_eq!(open(&shares, 12), Fp::new(77));
    }

    /// Returns `zeros` zeros, then follows a seeded generator.
    struct ZerosFirst(usize, crate::rng::InsecureTestRng);
    impl MpcRng for ZerosFirst {
        fn next_u64(&mut self) -> u64 {
            if self.0 > 0 {
                self.0 -= 1;
                0
            } else {
                self.1.next_u64()
            }
        }
    }

    /// The numbers that party `i` draws in a toss of the pair `(r, s)` come first, so zeros
    /// there make `r = 0`, or `r = s = 0`.
    #[test]
    fn a_zero_mask_is_discarded_without_anybody_seeing_it() {
        for zeros in [1, 2] {
            let mut source = CoinTossRandomness::with_generators(5, &mut |i| {
                Box::new(ZerosFirst(
                    zeros,
                    crate::rng::InsecureTestRng::new(i as u64),
                ))
            })
            .unwrap();
            let r = source.shared_nonzero_mask().unwrap();
            assert_ne!(open(&r, 5), Fp::zero());
        }
        // Generators that are stuck at zero end in an error, not in a loop or a zero mask.
        let mut stuck = CoinTossRandomness::with_generators(3, &mut |_| {
            Box::new(Scripted(Vec::new().into_iter()))
        })
        .unwrap();
        assert!(matches!(
            stuck.shared_nonzero_mask(),
            Err(MpcError::Protocol(_))
        ));
    }

    /// A column of entries `(100 + j, 200 + j)`.
    fn column(source: &mut CoinTossRandomness, m: usize) -> SecretColumn {
        (0..m as u64)
            .map(|j| {
                source
                    .share_own_inputs(&[Fp::new(100 + j), Fp::new(200 + j)])
                    .unwrap()
                    .concat()
            })
            .collect()
    }

    fn opened(col: &SecretColumn, n: usize) -> Vec<Vec<u64>> {
        col.iter()
            .map(|e| e.chunks(n).map(|s| open(s, n).value()).collect())
            .collect()
    }

    #[test]
    fn the_shuffle_permutes_entries_and_refreshes_every_share() {
        for (n, m) in [(3, 2), (3, 5), (4, 4), (5, 7)] {
            let mut source = CoinTossRandomness::new(n).unwrap();
            let before = column(&mut source, m);
            let (after, cost) = source.oblivious_shuffle(before.clone()).unwrap();
            let mut values = opened(&after, n);
            values.sort_unstable();
            assert_eq!(values, opened(&before, n), "n = {n}, m = {m}");
            let old: BTreeSet<u64> = before.iter().flatten().map(|s| s.y.value()).collect();
            assert!(after.iter().flatten().all(|s| !old.contains(&s.y.value())));
            assert_eq!(cost.items, m);
            assert_eq!(cost.fresh_sharings, 2 * m);
            let passes = n.div_ceil(2);
            let switches = WaksmanNetwork::try_new(m).unwrap().switch_count();
            assert_eq!(cost.switches, passes * switches);
        }
    }

    /// Every order of three entries comes up about equally often, and it is the composition
    /// of the parties' own permutations.
    #[test]
    fn the_shuffle_reaches_every_order_about_equally() {
        let mut source = CoinTossRandomness::new_seeded(3, 5).unwrap();
        let col = column(&mut source, 3);
        let mut counts = std::collections::BTreeMap::new();
        for _ in 0..1200 {
            let (after, _) = source.oblivious_shuffle(col.clone()).unwrap();
            let order: Vec<u64> = opened(&after, 3).iter().map(|e| e[0]).collect();
            *counts.entry(order).or_insert(0) += 1;
        }
        assert_eq!(counts.len(), 6);
        // Expectation 200, standard deviation below 13.
        assert!(
            counts.values().all(|c| (130..=270).contains(c)),
            "{counts:?}"
        );
    }

    /// The composition stays uniform when all but one of the permuting parties have fixed
    /// permutations: here only party 2 is random, then only party 1.
    #[test]
    fn one_random_party_is_enough_for_the_shuffle() {
        for random in [0, 1] {
            let mut orders = BTreeSet::new();
            for seed in 0..60 {
                let mut source = CoinTossRandomness::with_generators(3, &mut |i| {
                    Box::new(crate::rng::InsecureTestRng::new(if i == random {
                        1000 + seed
                    } else {
                        i as u64
                    }))
                })
                .unwrap();
                let col = column(&mut source, 3);
                let (after, _) = source.oblivious_shuffle(col).unwrap();
                orders.insert(opened(&after, 3));
            }
            assert_eq!(orders.len(), 6);
        }
    }

    /// Splitting the control bits over several sharings keeps each bit with its switch.
    #[test]
    fn the_shuffle_permutes_with_its_bits_split() {
        for bits_at_once in 1..=4 {
            let mut source = CoinTossRandomness::new(3).unwrap();
            source.bits_at_once = bits_at_once;
            let before = column(&mut source, 6);
            let (after, _) = source.oblivious_shuffle(before.clone()).unwrap();
            let mut values = opened(&after, 3);
            values.sort_unstable();
            assert_eq!(values, opened(&before, 3));
        }
        // Both chosen permutations are applied, so the switches got the bits they need.
        let orders = [3, 1000].map(|bits_at_once| {
            let mut source = CoinTossRandomness::with_generators(3, &mut |_| {
                Box::new(Scripted(Vec::new().into_iter()))
            })
            .unwrap();
            source.bits_at_once = bits_at_once;
            let col = column(&mut source, 6);
            opened(&source.oblivious_shuffle(col).unwrap().0, 3)
        });
        assert_eq!(orders[0], orders[1]);
    }

    /// `require_shufflable_column` refuses the first two columns, and
    /// `require_canonical_sharing` the third.
    #[test]
    fn the_shuffle_refuses_what_it_cannot_permute() {
        let mut source = CoinTossRandomness::new_seeded(5, 9).unwrap();
        let good = column(&mut source, 3);
        // A product of degree 2t, a ragged column, and shares out of order.
        let mut product = good.clone();
        let squared = mul_shares_raw(&good[0][..5], &good[0][..5]).unwrap();
        product[0][..5].copy_from_slice(&squared);
        let mut ragged = good.clone();
        ragged[1].truncate(5);
        let mut swapped = good.clone();
        for entry in &mut swapped {
            for element in entry.chunks_mut(5) {
                element.swap(0, 1);
            }
        }
        for bad in [product, ragged, swapped] {
            assert!(matches!(
                source.oblivious_shuffle(bad),
                Err(MpcError::Protocol(_))
            ));
        }
        // The refusals came before any draw.
        let mut twin = CoinTossRandomness::new_seeded(5, 9).unwrap();
        let _ = column(&mut twin, 3);
        assert_eq!(source.shared_mask(), twin.shared_mask());
        // One entry has nowhere to go.
        let one = vec![good[0].clone()];
        let (same, cost) = source.oblivious_shuffle(one.clone()).unwrap();
        assert_eq!((same, cost.fresh_sharings), (one, 0));
    }

    #[test]
    fn it_is_labelled_and_still_refused_for_deployment() {
        let source = CoinTossRandomness::new(3).unwrap();
        assert_eq!(
            source.randomness_model(),
            RandomnessModel::HonestMajorityCoinToss
        );
        assert!(source.require_deployable().is_err());
        assert!(CoinTossRandomness::new(1).is_err());
        assert!(CoinTossRandomness::new(vss::MAX_VSS_PARTIES + 1).is_err());
        assert!(!format!("{source:?}").contains("Rng"));
    }
}
