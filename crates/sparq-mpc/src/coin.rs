//! Commit-then-reveal public coin for the batched IT-MAC check (design §2.5 step 2).
//!
//! The batched check in [`MacSession`](crate::shamir::MacSession) weights every
//! authenticated value by a random challenge `χ_j`. Its soundness needs two things of
//! that challenge: no party may be able to predict it while it can still change its
//! deviation, and every party must derive the same one. This module is the protocol that
//! delivers both, written as one state machine **per party** so that each step uses only
//! what that party holds plus what was broadcast:
//!
//! 1. **Commit.** Party `i` draws a fresh 32-byte seed and broadcasts
//!    `H(tag ‖ context ‖ i ‖ seed_i)` ([`CoinParty::commit`]).
//! 2. **Reveal.** Only after it holds all `n` commitments does party `i` broadcast its
//!    seed ([`CommittedParty::reveal`]).
//! 3. **Derive.** Party `i` checks every revealed seed against the commitment it recorded
//!    in step 2 and hashes all `n` seeds into the shared [`Challenge`]
//!    ([`RevealingParty::derive`]). A missing or mismatching reveal is an abort.
//!
//! The typestate (`CoinParty → CommittedParty → RevealingParty`) makes the order
//! structural: a party has no seed to send before it has fixed the commitment vector it
//! will verify against.
//!
//! ## Why the shares under check are not committed to
//!
//! The coin is drawn after the multiplications under check have finished. At that point
//! the honest parties hold at least `t + 1` shares of every degree-`t` sharing, and `t + 1`
//! shares determine the shared value. The corrupted parties therefore cannot move a value
//! after they learn `χ`: all they can do is send wrong shares at an open, which the strict
//! degree-`t` open ([`crate::robust::reconstruct_strict`]) rejects. Hashing the shares, or
//! commitments to them, into the coin would add nothing to that argument, and a coin that
//! is *only* such a hash can be recomputed offline by a party looking for a favourable
//! value.
//!
//! ## What the coin guarantees, and what it assumes
//!
//! With at least one honest party, `χ` is unpredictable until that party reveals, because
//! its seed is 32 fresh random bytes behind a SHA-512 commitment (hiding and binding in the
//! random-oracle model). The last party to reveal can see `χ` first and refuse to reveal,
//! but that only aborts the run: the session is dead
//! (see [`MacSession`](crate::shamir::MacSession)) and nothing has been opened. So each
//! guess at a favourable `χ` costs one live, visible abort; there is no offline search.
//!
//! The context (party count, threshold, check index, batch length) and the committing
//! party's index are hashed in, so a commitment copied from another party, or replayed from
//! another check of the same session, does not verify. The context does not name the
//! session: a commitment and its seed replayed from another session of the same shape do
//! verify. That gains nothing, because one honest party's fresh seed still randomises `χ`.
//!
//! The messages must travel over an **authenticated broadcast** channel: if a corrupted
//! party can show different honest parties different commitments, they derive different
//! challenges. This crate simulates all `n` parties in one process, so it supplies that
//! channel trivially ([`toss`]); [`crate::transport`] does not carry coin messages yet.
//! The construction has had no external review (sq-qhy4).

use crate::field::{Fp, P};
use crate::partial::MpcError;
use crate::rng::MpcRng;
use sha2::{Digest, Sha512};
use zeroize::Zeroizing;

/// Domain-separation tag for every hash in this module. Versioned: `v2` is the
/// commit-then-reveal coin. It must not collide with another hash use in the crate, such
/// as [`crate::term_encode::DOMAIN_TAG`].
const COIN_DOMAIN_TAG: &[u8] = b"sparq-mpc/mac-check-challenge/v2\0";

/// Bytes in one party's coin seed.
const SEED_BYTES: usize = 32;

/// A party's coin contribution. Secret until it is revealed.
pub(crate) type Seed = [u8; SEED_BYTES];

/// A broadcast commitment to one [`Seed`].
pub(crate) type Commitment = [u8; 64];

/// What one party broadcasts in one toss: its commitment, then its seed.
pub(crate) const BROADCAST_BYTES_PER_PARTY: usize =
    std::mem::size_of::<Commitment>() + std::mem::size_of::<Seed>();

/// The public parameters one coin toss is bound to. Every party knows these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CoinContext {
    /// Party count `n`.
    pub(crate) parties: usize,
    /// Corruption threshold `t`.
    pub(crate) threshold: usize,
    /// How many batched checks this session ran before this one.
    pub(crate) check_index: u64,
    /// How many authenticated values the challenge will weight.
    pub(crate) batch_len: usize,
}

impl CoinContext {
    /// A hasher that has absorbed the domain tag, a phase label and the context. Every
    /// field is fixed width, so the encoding is unambiguous.
    fn hasher(&self, phase: u8) -> Sha512 {
        let mut h = Sha512::new();
        h.update(COIN_DOMAIN_TAG);
        h.update([phase]);
        h.update((self.parties as u64).to_be_bytes());
        h.update((self.threshold as u64).to_be_bytes());
        h.update(self.check_index.to_be_bytes());
        h.update((self.batch_len as u64).to_be_bytes());
        h
    }

    fn commitment(&self, party: usize, seed: &Seed) -> Commitment {
        let mut h = self.hasher(PHASE_COMMIT);
        h.update((party as u64).to_be_bytes());
        h.update(seed);
        h.finalize().into()
    }
}

const PHASE_COMMIT: u8 = 0;
const PHASE_ROOT: u8 = 1;
const PHASE_EXPAND: u8 = 2;

/// Party `index` (0-based) before it has broadcast anything.
pub(crate) struct CoinParty {
    context: CoinContext,
    index: usize,
    seed: Zeroizing<Seed>,
}

/// A party that has broadcast its commitment and is waiting for the others'.
pub(crate) struct CommittedParty {
    context: CoinContext,
    index: usize,
    seed: Zeroizing<Seed>,
}

/// A party that has fixed the commitment vector and broadcast its seed.
#[derive(Debug)]
pub(crate) struct RevealingParty {
    context: CoinContext,
    commitments: Vec<Commitment>,
}

impl CoinParty {
    /// Draw this party's seed from its own randomness.
    pub(crate) fn new(context: CoinContext, index: usize, rng: &mut dyn MpcRng) -> Self {
        let mut seed = Zeroizing::new([0u8; SEED_BYTES]);
        for word in seed.chunks_exact_mut(8) {
            word.copy_from_slice(&rng.next_u64().to_be_bytes());
        }
        CoinParty {
            context,
            index,
            seed,
        }
    }

    /// Phase 1: the commitment to broadcast.
    pub(crate) fn commit(self) -> (CommittedParty, Commitment) {
        let commitment = self.context.commitment(self.index, &self.seed);
        (
            CommittedParty {
                context: self.context,
                index: self.index,
                seed: self.seed,
            },
            commitment,
        )
    }
}

impl CommittedParty {
    /// Phase 2: fix the received commitments, then hand over the seed to broadcast.
    ///
    /// Refuses to reveal unless there is one commitment per party and this party's own
    /// slot holds the commitment it actually sent.
    pub(crate) fn reveal(
        self,
        commitments: &[Commitment],
    ) -> Result<(RevealingParty, Seed), MpcError> {
        if commitments.len() != self.context.parties {
            return Err(MpcError::Protocol(format!(
                "coin toss: expected {} commitments, received {}; refusing to reveal",
                self.context.parties,
                commitments.len()
            )));
        }
        if commitments.get(self.index) != Some(&self.context.commitment(self.index, &self.seed)) {
            return Err(MpcError::Protocol(format!(
                "coin toss: the commitment broadcast for party {} is not the one it sent; \
                 refusing to reveal",
                self.index + 1
            )));
        }
        Ok((
            RevealingParty {
                context: self.context,
                commitments: commitments.to_vec(),
            },
            *self.seed,
        ))
    }
}

impl RevealingParty {
    /// Phase 3: verify every reveal against the recorded commitments and derive the
    /// challenge. `None` is a party that sent nothing.
    pub(crate) fn derive(self, reveals: &[Option<Seed>]) -> Result<Challenge, MpcError> {
        if reveals.len() != self.commitments.len() {
            return Err(MpcError::Protocol(format!(
                "coin toss: expected {} reveals, received {}",
                self.commitments.len(),
                reveals.len()
            )));
        }
        let mut root = self.context.hasher(PHASE_ROOT);
        for (party, (reveal, commitment)) in reveals.iter().zip(&self.commitments).enumerate() {
            let Some(seed) = reveal else {
                return Err(MpcError::Protocol(format!(
                    "coin toss: party {} committed but did not reveal; aborting",
                    party + 1
                )));
            };
            if self.context.commitment(party, seed) != *commitment {
                return Err(MpcError::Protocol(format!(
                    "coin toss: party {}'s reveal does not open its commitment; aborting",
                    party + 1
                )));
            }
            root.update(seed);
        }
        Ok(Challenge {
            context: self.context,
            root: root.finalize().into(),
        })
    }
}

/// The agreed public coin, expanded on demand into field challenges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Challenge {
    context: CoinContext,
    root: [u8; 64],
}

impl Challenge {
    /// The coefficients `χ_1..χ_k`, one per value in the batch.
    ///
    /// Each folds 128 hash bits into the 61-bit field, which is statistically uniform over
    /// all of `F_p`. Zero is included: `χ_j = 0` drops value `j` from the check, which is
    /// the `1/p` term already in the soundness bound.
    pub(crate) fn coefficients(&self) -> Vec<Fp> {
        (0..self.context.batch_len as u64)
            .map(|j| {
                let mut h = self.context.hasher(PHASE_EXPAND);
                h.update(self.root);
                h.update(j.to_be_bytes());
                let digest = h.finalize();
                let mut be = [0u8; 16];
                be.copy_from_slice(&digest[..16]);
                Fp::new((u128::from_be_bytes(be) % u128::from(P)) as u64)
            })
            .collect()
    }
}

/// The broadcast channel of one toss. Every method hands on one message. The tests replace what
/// corrupted parties send; a broadcast passes through once, so every party gets the same one.
pub(crate) trait CoinWire {
    fn commitment(&mut self, _party: usize, message: Commitment) -> Commitment {
        message
    }
    fn reveal(&mut self, _party: usize, message: Seed) -> Option<Seed> {
        Some(message)
    }
}

/// A broadcast channel that delivers everything unchanged.
pub(crate) struct IdealBroadcast;

impl CoinWire for IdealBroadcast {}

/// Run the whole toss for all `n` simulated parties over an ideal broadcast channel, with one
/// generator that plays every party's, and return the challenge they agree on.
pub(crate) fn toss(context: CoinContext, rng: &mut dyn MpcRng) -> Result<Challenge, MpcError> {
    let parties = (0..context.parties)
        .map(|index| CoinParty::new(context, index, rng))
        .collect();
    toss_between(parties, &mut IdealBroadcast)
}

/// Run the whole toss between `parties`, each of which has drawn its own seed.
///
/// Every party runs its own [`RevealingParty::derive`]; a disagreement is an abort rather
/// than an assumption, although a broadcast cannot produce one.
pub(crate) fn toss_between(
    parties: Vec<CoinParty>,
    wire: &mut dyn CoinWire,
) -> Result<Challenge, MpcError> {
    let mut committed = Vec::with_capacity(parties.len());
    let mut commitments = Vec::with_capacity(parties.len());
    for (index, party) in parties.into_iter().enumerate() {
        let (party, commitment) = party.commit();
        committed.push(party);
        commitments.push(wire.commitment(index, commitment));
    }
    let mut revealing = Vec::with_capacity(committed.len());
    let mut reveals = Vec::with_capacity(committed.len());
    for (index, party) in committed.into_iter().enumerate() {
        let (party, seed) = party.reveal(&commitments)?;
        revealing.push(party);
        reveals.push(wire.reveal(index, seed));
    }
    let mut agreed: Option<Challenge> = None;
    for party in revealing {
        let challenge = party.derive(&reveals)?;
        match &agreed {
            Some(first) if *first != challenge => {
                return Err(MpcError::Protocol(
                    "coin toss: two parties derived different challenges; aborting".to_string(),
                ));
            }
            Some(_) => {}
            None => agreed = Some(challenge),
        }
    }
    agreed.ok_or_else(|| MpcError::Protocol("coin toss: no parties".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::InsecureTestRng;

    const CONTEXT: CoinContext = CoinContext {
        parties: 5,
        threshold: 2,
        check_index: 3,
        batch_len: 4,
    };

    /// Five parties, each with its OWN randomness source, run up to the reveal phase.
    fn revealed(context: CoinContext, seed: u64) -> (Vec<RevealingParty>, Vec<Option<Seed>>) {
        let (parties, commitments): (Vec<_>, Vec<_>) = (0..context.parties)
            .map(|i| {
                let mut own_rng = InsecureTestRng::new(seed + 1000 * i as u64);
                CoinParty::new(context, i, &mut own_rng).commit()
            })
            .unzip();
        parties
            .into_iter()
            .map(|p| p.reveal(&commitments).unwrap())
            .map(|(p, s)| (p, Some(s)))
            .unzip()
    }

    fn protocol_error(result: Result<Challenge, MpcError>) -> String {
        match result {
            Err(MpcError::Protocol(detail)) => detail,
            other => panic!("expected a protocol abort, got {other:?}"),
        }
    }

    /// Every party, from its own state and the broadcasts alone, derives the same
    /// challenge vector.
    #[test]
    fn all_parties_derive_the_same_challenge() {
        let (parties, reveals) = revealed(CONTEXT, 7);
        let coefficients: Vec<Vec<Fp>> = parties
            .into_iter()
            .map(|p| p.derive(&reveals).unwrap().coefficients())
            .collect();
        assert_eq!(coefficients.len(), CONTEXT.parties);
        assert_eq!(coefficients[0].len(), CONTEXT.batch_len);
        assert!(coefficients.iter().all(|c| *c == coefficients[0]));
        // One challenge per value, not one repeated challenge.
        assert_ne!(coefficients[0][0], coefficients[0][1]);
    }

    /// One honest party's fresh seed re-randomises every coefficient, so the other `n − 1`
    /// parties cannot fix the coin between them.
    #[test]
    fn a_single_partys_seed_moves_every_coefficient() {
        let toss_with = |changed: Option<usize>| {
            let (parties, commitments): (Vec<_>, Vec<_>) = (0..CONTEXT.parties)
                .map(|i| {
                    let seed = i as u64 + if changed == Some(i) { 100 } else { 0 };
                    CoinParty::new(CONTEXT, i, &mut InsecureTestRng::new(seed)).commit()
                })
                .unzip();
            let (mut parties, reveals): (Vec<_>, Vec<_>) = parties
                .into_iter()
                .map(|p| p.reveal(&commitments).unwrap())
                .map(|(p, s)| (p, Some(s)))
                .unzip();
            parties.remove(0).derive(&reveals).unwrap().coefficients()
        };
        let before = toss_with(None);
        for party in 0..CONTEXT.parties {
            let after = toss_with(Some(party));
            assert!(
                before.iter().zip(&after).all(|(x, y)| x != y),
                "party {}'s seed must move the coin",
                party + 1
            );
        }
    }

    /// A short seed could be searched offline from its commitment, and short coefficients
    /// would weaken the check, so both must use their full width.
    #[test]
    fn seeds_and_coefficients_use_their_full_width() {
        let mut rng = InsecureTestRng::new(5);
        let [a, b] = [0, 1].map(|i| CoinParty::new(CONTEXT, i, &mut rng));
        for (word, (x, y)) in a.seed.chunks(8).zip(b.seed.chunks(8)).enumerate() {
            assert_ne!(x, y, "seed word {word} is not random");
        }
        let wide = CoinContext {
            batch_len: 64,
            ..CONTEXT
        };
        let bits = toss(wide, &mut rng)
            .unwrap()
            .coefficients()
            .iter()
            .fold(0, |acc, chi| acc | chi.value());
        assert_eq!(bits, (1 << 61) - 1, "some bit is never set in 64 draws");
    }

    #[test]
    fn a_changed_broadcast_commitment_stops_the_toss_before_reveal() {
        struct ChangeFirst;
        impl CoinWire for ChangeFirst {
            fn commitment(&mut self, party: usize, mut message: Commitment) -> Commitment {
                if party == 0 {
                    message[0] ^= 1;
                }
                message
            }

            fn reveal(&mut self, _: usize, _: Seed) -> Option<Seed> {
                panic!("the first party must refuse to reveal");
            }
        }

        let parties = (0..CONTEXT.parties)
            .map(|i| CoinParty::new(CONTEXT, i, &mut InsecureTestRng::new(i as u64)))
            .collect();
        let detail = protocol_error(toss_between(parties, &mut ChangeFirst));
        assert!(
            detail.contains("commitment broadcast for party 1"),
            "{detail}"
        );
    }

    /// A party that changes its seed after seeing the others' is caught by every verifier.
    #[test]
    fn a_reveal_that_does_not_open_its_commitment_aborts() {
        for cheater in 0..CONTEXT.parties {
            let (parties, mut reveals) = revealed(CONTEXT, 11);
            reveals[cheater].as_mut().unwrap()[0] ^= 1;
            for party in parties {
                let detail = protocol_error(party.derive(&reveals));
                assert!(
                    detail.contains(&format!("party {}'s reveal", cheater + 1)),
                    "{detail}"
                );
            }
        }
    }

    /// The last party to reveal can see the coin and refuse; that is an abort, not a
    /// second draw.
    #[test]
    fn a_withheld_reveal_aborts() {
        let (mut parties, mut reveals) = revealed(CONTEXT, 13);
        reveals[4] = None;
        let detail = protocol_error(parties.remove(0).derive(&reveals));
        assert!(detail.contains("party 5 committed but did not reveal"));
        // Dropping the entry entirely is refused as well.
        reveals.pop();
        let detail = protocol_error(parties.remove(0).derive(&reveals));
        assert!(detail.contains("expected 5 reveals, received 4"));
    }

    /// A corrupted party cannot cancel or bias an honest contribution by copying that
    /// party's commitment and later its reveal: the committing index is hashed in.
    #[test]
    fn a_copied_commitment_does_not_open_for_another_party() {
        let (parties, mut commitments): (Vec<_>, Vec<_>) = (0..CONTEXT.parties)
            .map(|i| CoinParty::new(CONTEXT, i, &mut InsecureTestRng::new(i as u64)).commit())
            .unzip();
        // Party 5 rebroadcasts party 1's commitment, and later its seed.
        commitments[4] = commitments[0];
        let (verifier, seed_1) = parties
            .into_iter()
            .next()
            .unwrap()
            .reveal(&commitments)
            .unwrap();
        let mut reveals = vec![Some(seed_1); CONTEXT.parties];
        for (i, reveal) in reveals.iter_mut().enumerate().take(4).skip(1) {
            let party = CoinParty::new(CONTEXT, i, &mut InsecureTestRng::new(i as u64));
            *reveal = Some(*party.seed);
        }
        let detail = protocol_error(verifier.derive(&reveals));
        assert!(detail.contains("party 5's reveal"), "{detail}");
    }

    /// A party reveals only against a complete commitment vector that carries its own
    /// commitment unmodified.
    #[test]
    fn a_party_refuses_to_reveal_before_the_commitments_are_fixed() {
        let commit = |i: usize| CoinParty::new(CONTEXT, i, &mut InsecureTestRng::new(9)).commit();
        let commitments: Vec<Commitment> = (0..CONTEXT.parties).map(|i| commit(i).1).collect();
        assert!(matches!(
            commit(0).0.reveal(&commitments[..4]),
            Err(MpcError::Protocol(_))
        ));
        let mut replaced = commitments.clone();
        replaced[0] = commitments[1];
        assert!(matches!(
            commit(0).0.reveal(&replaced),
            Err(MpcError::Protocol(_))
        ));
        assert!(commit(0).0.reveal(&commitments).is_ok());
    }

    /// Commitments and coefficients are bound to every context field, so neither can be
    /// replayed into another check.
    #[test]
    fn the_context_separates_checks() {
        let seed = [5u8; SEED_BYTES];
        let variants = [
            CoinContext {
                parties: 6,
                ..CONTEXT
            },
            CoinContext {
                threshold: 1,
                ..CONTEXT
            },
            CoinContext {
                check_index: 4,
                ..CONTEXT
            },
            CoinContext {
                batch_len: 5,
                ..CONTEXT
            },
        ];
        for other in variants {
            assert_ne!(CONTEXT.commitment(0, &seed), other.commitment(0, &seed));
        }
        assert_ne!(CONTEXT.commitment(0, &seed), CONTEXT.commitment(1, &seed));
    }

    /// The communication figure counts exactly the two messages a party broadcasts.
    #[test]
    fn broadcast_size_is_one_commitment_and_one_seed() {
        let mut rng = InsecureTestRng::new(7);
        let (_, commitment) = CoinParty::new(CONTEXT, 0, &mut rng).commit();
        assert_eq!(BROADCAST_BYTES_PER_PARTY, commitment.len() + SEED_BYTES);
    }

    /// The expansion of a root into coefficients, computed independently: the first 128 bits
    /// of each SHA-512 digest, reduced modulo `P`. Parties must agree on it exactly.
    #[test]
    fn coefficients_match_an_independent_computation() {
        let challenge = Challenge {
            context: CONTEXT,
            root: [7; 64],
        };
        let expected = [
            1_124_880_486_947_464_858,
            2_215_154_341_595_865_408,
            1_347_193_901_175_340_807,
            334_907_965_709_495_146,
        ];
        assert_eq!(challenge.coefficients(), expected.map(Fp::new));
    }

    /// The in-process driver is the same protocol: fresh randomness gives a fresh coin.
    #[test]
    fn toss_agrees_and_is_fresh_per_call() {
        let mut rng = InsecureTestRng::new(21);
        let a = toss(CONTEXT, &mut rng).unwrap();
        let b = toss(CONTEXT, &mut rng).unwrap();
        assert_eq!(a.coefficients().len(), CONTEXT.batch_len);
        assert_ne!(a.coefficients(), b.coefficients());
    }
}
