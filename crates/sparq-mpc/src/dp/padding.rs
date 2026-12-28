//! The proof that shared padding bits are bits. See the parent module.
//!
//! A drawer is a party that draws padding. It shares bits `b_1..b_m` and proves that each of them
//! is 0 or 1. The other parties learn nothing about the bits from the proof. As in the proofs on
//! shared data of Prio (Corrigan-Gibbs and Boneh, NSDI 2017, Section 4), the parties compare two
//! polynomials at one random point. For at most [`BLOCK`] bits:
//!
//! 1. The drawer draws a random number `r`. Let `f` be the polynomial of degree at most `m` with
//!    `f(0) = r` and `f(j) = b_j`. All `b_j` are bits exactly when `f (f - 1)` is zero at `1..=m`,
//!    so exactly when `f (f - 1) = Z q` for a polynomial `q` of degree at most `m`, where
//!    `Z = (X - 1) ... (X - m)`.
//! 2. The drawer shares `r` and the values of `q` at the `m + 1` points after `m`.
//! 3. When all drawers have shared everything, the parties open one random point `z`.
//! 4. Each party computes its shares of `f(z)` and `q(z)`, which are fixed linear combinations of
//!    values that it has shares of. The parties open both and check `f(z) (f(z) - 1) = Z(z) q(z)`.
//!
//! **Soundness.** Suppose that every sharing is consistent, and that nobody can predict `z`. If some
//! `b_j` is not a bit, then `f (f - 1) - Z q` is not zero, whatever was shared for `q`. Its degree
//! is at most `2m`, so it is zero at `z` with probability at most `2m / (p - m)`. A corrupted
//! party can send a wrong share when a value is opened. Both openings have degree `t` and refuse
//! any inconsistent share, so up to `t` wrong shares are always noticed.
//!
//! **Secrecy.** `z` is not one of the points `1..=m`, so `r` has a non-zero weight in `f(z)`, which
//! is therefore uniform. `q(z)` follows from `f(z)`. The sharings of `r` and of the values of `q`
//! are fresh, so the opened shares show nothing more than the two values.

use crate::field::Fp;
use crate::partial::MpcError;
use crate::randomness::{checked_vss_own_input, require_canonical_sharing, DistributedRandomness};
use crate::rng::{MpcRng, SecureRng};
use crate::robust::reconstruct_strict;
use crate::shamir::{add_shares, lagrange_weights_at, scale, Share};
use zeroize::Zeroizing;

/// The most bits that one proof covers. The work for a proof grows with the square of its length.
pub(super) const BLOCK: usize = 256;

/// What the proofs of one release cost: counted, not measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitProofCost {
    /// The values that the drawers shared for their proofs, in addition to the bits.
    pub sharings: usize,
    /// The values that the parties opened: the random point, and two for each proof.
    pub opens: usize,
}

/// The shares for one proof.
struct Proof<'a> {
    bits: &'a [Vec<Share>],
    /// A sharing of `r`.
    mask: Vec<Share>,
    /// Sharings of `q(m + 1)..=q(2m + 1)`.
    quotient: Vec<Vec<Share>>,
}

/// The values of `q` at `m + 1..=2m + 1`, for `values = [r, b_1, .., b_m]`.
fn quotient(values: &[Fp]) -> Zeroizing<Vec<Fp>> {
    let m = values.len() - 1;
    // The backward differences of `f` at its last known point. A step to the next point needs
    // additions only, because the difference of order `m` is constant.
    let mut row = Zeroizing::new(values.to_vec());
    let mut differences = Zeroizing::new(Vec::with_capacity(m + 1));
    for left in (0..=m).rev() {
        differences.push(row[left]);
        for i in 0..left {
            row[i] = row[i + 1].sub(row[i]);
        }
    }
    let mut result = Zeroizing::new(Vec::with_capacity(m + 1));
    for x in m + 1..=2 * m + 1 {
        for i in (0..m).rev() {
            differences[i] = differences[i].add(differences[i + 1]);
        }
        let f = differences[0];
        let z = vanishing(m, Fp::new(x as u64));
        result.push(f.mul(f.sub(Fp::one())).mul(z.inv()));
    }
    result
}

/// `Z(x) = (x - 1) ... (x - m)`.
fn vanishing(m: usize, x: Fp) -> Fp {
    (1..=m as u64).fold(Fp::one(), |z, j| z.mul(x.sub(Fp::new(j))))
}

/// Step 2: one drawer shares its proof for `bits`, whose sharings are `shared`.
fn prove<'a>(
    source: &mut dyn DistributedRandomness,
    n: usize,
    rng: &mut dyn MpcRng,
    bits: &[Fp],
    shared: &'a [Vec<Share>],
) -> Result<Proof<'a>, MpcError> {
    let mut values = Zeroizing::new(Vec::with_capacity(bits.len() + 1));
    values.push(rng.next_fp());
    values.extend_from_slice(bits);
    let mask = checked_vss_own_input(source, n, values[0])?;
    let quotient = quotient(&values)
        .iter()
        .map(|&q| checked_vss_own_input(source, n, q))
        .collect::<Result<_, _>>()?;
    Ok(Proof {
        bits: shared,
        mask,
        quotient,
    })
}

/// The public weights that turn shares of the values into shares of `f(z)` and `q(z)`.
struct Weights {
    z: Fp,
    f: Vec<Fp>,
    q: Vec<Fp>,
}

impl Weights {
    fn new(m: usize, z: Fp) -> Self {
        let m = m as u64;
        let at = |points: std::ops::RangeInclusive<u64>| {
            lagrange_weights_at(&points.collect::<Vec<_>>(), z)
        };
        Weights {
            z,
            f: at(0..=m),
            q: at(m + 1..=2 * m + 1),
        }
    }
}

/// Step 4, before the opening: the shares of `f(z)` and `q(z)` that the parties broadcast.
fn combine(proof: &Proof<'_>, weights: &Weights) -> Result<[Vec<Share>; 2], MpcError> {
    let weighted = |values: &mut dyn Iterator<Item = &Vec<Share>>, weights: &[Fp]| {
        let mut sum = scale(&proof.mask, Fp::zero());
        for (value, &weight) in values.zip(weights) {
            sum = add_shares(&sum, &scale(value, weight))?;
        }
        Ok::<_, MpcError>(sum)
    };
    Ok([
        weighted(
            &mut std::iter::once(&proof.mask).chain(proof.bits),
            &weights.f,
        )?,
        weighted(&mut proof.quotient.iter(), &weights.q)?,
    ])
}

/// Step 4, the opening: whether the opened values satisfy the equation for `m` bits.
fn accept([f, q]: &[Vec<Share>; 2], m: usize, z: Fp, t: usize) -> Result<bool, MpcError> {
    let (f, q) = (reconstruct_strict(f, t)?, reconstruct_strict(q, t)?);
    Ok(f.mul(f.sub(Fp::one())) == vanishing(m, z).mul(q))
}

/// Each drawer shares its bits and proves that they are bits. `drawers` holds the bits of one
/// party each, in the order of the parties. Returns all sharings of bits, in the same order.
pub(super) fn share_proved_bits(
    source: &mut dyn DistributedRandomness,
    drawers: &[Zeroizing<Vec<Fp>>],
) -> Result<(Vec<Vec<Share>>, BitProofCost), MpcError> {
    let (n, t) = (source.parties(), source.threshold());
    let mut sharings = Vec::new();
    for bits in drawers {
        for &bit in bits.iter() {
            sharings.push(checked_vss_own_input(source, n, bit)?);
        }
    }
    let mut cost = BitProofCost {
        sharings: 0,
        opens: 1,
    };
    let mut proofs = Vec::new();
    let mut rest = &sharings[..];
    for (party, bits) in (1u64..).zip(drawers) {
        // Every drawer uses a generator of its own.
        let rng = &mut SecureRng::from_os();
        for block in bits.chunks(BLOCK) {
            let (shared, later) = rest.split_at(block.len());
            rest = later;
            let proof = prove(source, n, rng, block, shared)?;
            cost.sharings += 1 + proof.quotient.len();
            cost.opens += 2;
            proofs.push((party, proof));
        }
    }

    // Everything that a drawer could still change is shared by now.
    let point = source.shared_mask()?;
    require_canonical_sharing(&point, n)?;
    let z = reconstruct_strict(&point, t)?;
    if (1..=BLOCK as u64).contains(&z.value()) {
        // f(z) would be one of the bits. The probability is BLOCK / p.
        return Err(MpcError::Protocol(
            "padding bits: the random point is not usable, run the release again".into(),
        ));
    }
    let mut weights: Option<Weights> = None;
    for (party, proof) in &proofs {
        let m = proof.bits.len();
        // Nearly all blocks have the same length and so the same weights.
        let weights = match &mut weights {
            Some(w) if w.f.len() == m + 1 => w,
            other => other.insert(Weights::new(m, z)),
        };
        if !accept(&combine(proof, weights)?, m, weights.z, t)? {
            return Err(MpcError::Tampered {
                detail: format!("party {party} shared a padding bit that is neither 0 nor 1"),
                cheaters: vec![*party],
            });
        }
    }
    drop(proofs);
    Ok((sharings, cost))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coin_toss::CoinTossRandomness;
    use crate::field::P;
    use crate::oblivious::{SecretColumn, ShuffleCost};
    use crate::randomness::test_sources::RecordingSource;
    use crate::randomness::RandomnessModel;
    use crate::rng::InsecureTestRng;
    use crate::shamir::ShamirBackend;
    use crate::vss::exact::{subsets, Scripted};

    fn bits(values: &[u64]) -> Zeroizing<Vec<Fp>> {
        Zeroizing::new(values.iter().map(|&v| Fp::new(v)).collect())
    }

    /// A source whose sharings of own inputs come from `share`, and whose random point is `point`.
    struct Hooked<F> {
        n: usize,
        share: F,
        point: Vec<Share>,
    }

    impl<F: FnMut(Fp) -> Vec<Share>> DistributedRandomness for Hooked<F> {
        fn randomness_model(&self) -> RandomnessModel {
            RandomnessModel::HonestMajorityCoinToss
        }
        fn parties(&self) -> usize {
            self.n
        }
        fn threshold(&self) -> usize {
            (self.n - 1) / 2
        }
        fn shared_mask(&mut self) -> Result<Vec<Share>, MpcError> {
            Ok(self.point.clone())
        }
        fn shared_nonzero_mask(&mut self) -> Result<Vec<Share>, MpcError> {
            unreachable!()
        }
        fn vss_own_input(&mut self, secret: Fp) -> Result<Vec<Share>, MpcError> {
            Ok((self.share)(secret))
        }
        fn oblivious_shuffle(
            &mut self,
            _: SecretColumn,
        ) -> Result<(SecretColumn, ShuffleCost), MpcError> {
            unreachable!()
        }
    }

    #[test]
    fn honest_bits_are_accepted_at_every_length() {
        for m in [1, 2, 3, BLOCK - 1, BLOCK, BLOCK + 1, 2 * BLOCK + 3] {
            let source = &mut ShamirBackend::new_seeded(3, 5).unwrap().dealer();
            let some = |every: usize| {
                bits(
                    &(0..m)
                        .map(|i| u64::from(i % every == 0))
                        .collect::<Vec<_>>(),
                )
            };
            let drawers = [some(1), some(3), some(m + 1)];
            let (shared, cost) = share_proved_bits(source, &drawers).unwrap();
            let opened = shared.iter().map(|s| reconstruct_strict(s, 1).unwrap());
            assert!(opened.eq(drawers.iter().flat_map(|d| d.iter().copied())));
            let blocks = m.div_ceil(BLOCK);
            // One mask, and one more value of the quotient than there are bits, for each block.
            assert_eq!(cost.sharings, 3 * (m + 2 * blocks));
            assert_eq!(cost.opens, 1 + 6 * blocks);
        }
    }

    #[test]
    fn a_value_that_is_not_a_bit_is_refused_and_its_party_named() {
        let honest = [1, 1, 0, 0, 0];
        // The last pair adds up to 1, as an honest pair of bits could.
        for wrong in [vec![2], vec![P - 1], vec![1 << 40], vec![2, P - 1]] {
            for party in 0..3 {
                for at in 0..=honest.len() - wrong.len() {
                    let mut drawers = vec![bits(&honest); 3];
                    for (i, &value) in wrong.iter().enumerate() {
                        drawers[party][at + i] = Fp::new(value);
                    }
                    let source = &mut CoinTossRandomness::new(5).unwrap();
                    match share_proved_bits(source, &drawers) {
                        Err(MpcError::Tampered { cheaters, .. }) => {
                            assert_eq!(cheaters, [party as u64 + 1])
                        }
                        other => panic!("{other:?}"),
                    }
                }
            }
        }
        // In a later block of the last party.
        let mut long = bits(&vec![1; BLOCK + 9]);
        long[BLOCK + 4] = Fp::new(3);
        let source = &mut ShamirBackend::new_seeded(3, 5).unwrap().dealer();
        let err = share_proved_bits(source, &[bits(&vec![0; BLOCK + 9]), long]).unwrap_err();
        assert!(err.to_string().contains("party 2"), "{err}");
    }

    #[test]
    fn a_proof_for_other_bits_or_with_a_wrong_share_is_refused() {
        let (n, t) = (5, 2);
        let source = &mut ShamirBackend::new_seeded(n, 6).unwrap().dealer();
        let rng = &mut InsecureTestRng::new(6);
        let values = bits(&[1, 1, 0]);
        let shared: Vec<_> = values.iter().map(|&b| source.share(b)).collect();
        let weights = Weights::new(3, Fp::new(1 << 50));

        let proof = prove(source, n, rng, &values, &shared).unwrap();
        let opened = combine(&proof, &weights).unwrap();
        assert!(accept(&opened, 3, weights.z, t).unwrap());
        // Every number of wrong shares up to `t`, in either opening. Error correction would hide
        // a single one, and could follow two that fit each other.
        for value in 0..2 {
            for liars in 1..=t {
                let mut wrong = opened.clone();
                for share in &mut wrong[value][..liars] {
                    share.y = share.y.add(Fp::one());
                }
                assert!(accept(&wrong, 3, weights.z, t).is_err());
            }
        }

        // The proof is right, but for other bits than the shared ones.
        let other = prove(source, n, rng, &bits(&[1, 0, 0]), &shared).unwrap();
        let opened = combine(&other, &weights).unwrap();
        assert!(!accept(&opened, 3, weights.z, t).unwrap());
    }

    /// The mask hides the bits in the opened value, so nobody may be able to predict it.
    #[test]
    fn every_proof_has_a_fresh_mask() {
        let mut masks = std::collections::BTreeSet::new();
        for _ in 0..2 {
            let mut shared = Vec::new();
            let mut dealer = ShamirBackend::new_seeded(3, 5).unwrap().dealer();
            let point = dealer.share(Fp::new(1 << 50));
            let mut source = Hooked {
                n: 3,
                share: |secret: Fp| {
                    shared.push(secret.value());
                    dealer.share(secret)
                },
                point,
            };
            // The two bits come first. Each proof is a mask and two values of the quotient.
            share_proved_bits(&mut source, &[bits(&[1]), bits(&[1])]).unwrap();
            assert_eq!((shared.len(), &shared[..2]), (8, &[1, 1][..]));
            masks.extend([shared[2], shared[5]]);
        }
        assert_eq!(masks.len(), 4);
    }

    #[test]
    fn a_wrong_share_of_the_point_is_refused() {
        let (n, t) = (5, 2);
        for wrong in 1..=t {
            let mut dealer = ShamirBackend::new_seeded(n, 5).unwrap().dealer();
            let mut point = dealer.share(Fp::new(1 << 50));
            for share in &mut point[..wrong] {
                share.y = share.y.add(Fp::one());
            }
            let mut source = Hooked {
                n,
                share: |secret| dealer.share(secret),
                point,
            };
            let refused = share_proved_bits(&mut source, &[bits(&[1, 0])]);
            assert!(refused.is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_point_is_drawn_last_and_never_shows_a_bit() {
        let mut source = RecordingSource::new(ShamirBackend::new_seeded(3, 7).unwrap().dealer());
        let drawers = [bits(&[1, 0]), bits(&[0, 0])];
        let (_, cost) = share_proved_bits(&mut source, &drawers).unwrap();
        let names: Vec<_> = source.log.iter().map(|entry| entry.0).collect();
        let (last, before) = names.split_last().unwrap();
        assert_eq!(*last, "shared_mask");
        assert_eq!(before, vec!["vss_own_input"; 4 + cost.sharings]);

        // f(1) and f(2) are the bits themselves. f(0) is the mask.
        for (point, usable) in [(0, true), (1, false), (2, false), (BLOCK as u64 + 1, true)] {
            let mut dealer = ShamirBackend::new_seeded(3, 8).unwrap().dealer();
            let point = dealer.share(Fp::new(point));
            let mut source = Hooked {
                n: 3,
                share: |secret| dealer.share(secret),
                point,
            };
            let result = share_proved_bits(&mut source, &drawers);
            assert_eq!(result.is_ok(), usable, "{result:?}");
        }
    }

    /// What one drawer shares, and what the parties then broadcast.
    fn run(
        n: usize,
        values: &[Fp],
        mask: Fp,
        weights: &Weights,
        share: impl FnMut(Fp) -> Vec<Share>,
    ) -> (Vec<Vec<Share>>, [Vec<Share>; 2]) {
        let mut source = Hooked {
            n,
            share,
            point: Vec::new(),
        };
        let shared: Vec<_> = values
            .iter()
            .map(|&b| source.vss_own_input(b).unwrap())
            .collect();
        let rng = &mut Scripted(vec![mask].into_iter());
        let proof = prove(&mut source, n, rng, values, &shared).unwrap();
        let broadcast = combine(&proof, weights).unwrap();
        let mut all = shared.clone();
        all.push(proof.mask);
        all.extend(proof.quotient);
        (all, broadcast)
    }

    /// Exact secrecy of an honest party's padding. Take a run in which it drew `draw`. For every
    /// set of `t` other parties and every other draw, there is exactly one choice of the drawer's
    /// random numbers that gives this set the same shares, and everybody the same broadcast
    /// shares. The test computes it. All choices are equally likely, so what the set sees has the
    /// same probability for every draw.
    #[test]
    fn t_parties_and_the_proof_say_nothing_about_an_honest_partys_padding() {
        const M: u64 = 4;
        let padding = |draw: u64| bits(&(0..M).map(|i| u64::from(i < draw)).collect::<Vec<_>>());
        for n in [3usize, 4, 5] {
            let t = (n - 1) / 2;
            let mut toss = CoinTossRandomness::new_seeded(n, 0x5491).unwrap();
            let point = reconstruct_strict(&toss.shared_mask().unwrap(), t).unwrap();
            let weights = Weights::new(M as usize, point);
            for draw in 0..=M {
                let mask = Fp::new(1_000_003 * (draw + 1));
                let (seen, broadcast) = run(n, &padding(draw), mask, &weights, |secret| {
                    toss.vss_own_input(secret).unwrap()
                });
                assert!(accept(&broadcast, M as usize, point, t).unwrap());

                for coalition in subsets(n, t) {
                    // The polynomial of degree `t` that is 1 at zero and 0 at the coalition.
                    let shift = |x: u64| {
                        coalition.iter().fold(Fp::one(), |product, &c| {
                            let c = Fp::new(c);
                            product.mul(c.sub(Fp::new(x)).mul(c.inv()))
                        })
                    };
                    for other in 0..=M {
                        // The mask that keeps f(z) the same.
                        let moved = weights.f[1..]
                            .iter()
                            .zip(padding(draw).iter().zip(padding(other).iter()))
                            .fold(Fp::zero(), |sum, (w, (a, b))| sum.add(w.mul(a.sub(*b))));
                        let other_mask = mask.add(moved.mul(weights.f[0].inv()));
                        let mut old = seen.iter();
                        let (view, same) =
                            run(n, &padding(other), other_mask, &weights, |secret| {
                                let old = old.next().unwrap();
                                let change = secret.sub(reconstruct_strict(old, t).unwrap());
                                old.iter()
                                    .map(|s| Share {
                                        x: s.x,
                                        y: s.y.add(change.mul(shift(s.x))),
                                    })
                                    .collect()
                            });
                        assert_eq!(same, broadcast);
                        for (a, b) in seen.iter().zip(&view) {
                            for &member in &coalition {
                                assert_eq!(a[member as usize - 1], b[member as usize - 1]);
                            }
                        }
                        let sum: Fp = view[..M as usize].iter().fold(Fp::zero(), |sum, s| {
                            sum.add(reconstruct_strict(s, t).unwrap())
                        });
                        assert_eq!(sum, Fp::new(other));
                    }
                }
                // One party more, and the shares give the padding.
                for coalition in subsets(n, t + 1) {
                    let own = |s: &Vec<Share>| -> Vec<Share> {
                        coalition.iter().map(|&c| s[c as usize - 1]).collect()
                    };
                    let sum = seen[..M as usize].iter().fold(Fp::zero(), |sum, s| {
                        sum.add(reconstruct_strict(&own(s), t).unwrap())
                    });
                    assert_eq!(sum, Fp::new(draw));
                }
            }
        }
    }
}
