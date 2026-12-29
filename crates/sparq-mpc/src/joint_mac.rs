//! A MAC session without a trusted dealer: the parties make the key, the masks and the shuffle
//! together, and every owner shares its own input.
//!
//! [`crate::shamir::MacSession`] checks each multiplication with a secret MAC key `α`. With a
//! [`crate::shamir::ShamirDealer`] one trusted dealer draws `α`, the inputs' sharings, the masks
//! and the permutation. [`CoinTossRandomness::new_mac_session`] starts the same session on
//! [`CoinTossRandomness`], where the parties replace the dealer in all of these. The gates, the
//! check and the opens are the same code.
//!
//! The functions with this session end in `_through` and take the source instead of a backend:
//! [`crate::auth_join::experimental_tamper_evident_equal_through`], the two joins beside it,
//! [`crate::auth_compare::experimental_tamper_evident_greater_than_through`],
//! [`crate::auth_compare::experimental_tamper_evident_threshold_through`] and
//! [`crate::auth_disclose::experimental_tamper_evident_disclose_threshold_verdict_through`].
//!
//! ```
//! use sparq_mpc::coin_toss::CoinTossRandomness;
//! use sparq_mpc::{experimental_tamper_evident_equal_through, Fp};
//!
//! let mut parties = CoinTossRandomness::new(3).unwrap();
//! let equal = experimental_tamper_evident_equal_through(&mut parties, Fp::new(7), Fp::new(7));
//! assert!(equal.unwrap());
//! ```
//!
//! ## The model
//!
//! At most `t` of the `n ≥ 2t + 1` parties are corrupted, chosen before the run, and they may
//! deviate together in any way. An owner of inputs that is not one of the parties may be
//! corrupted as well. The parties have private authenticated channels, an authenticated broadcast
//! channel and synchronous rounds. The numbers come from ChaCha20 generators, one for each party,
//! and the public challenge rests on SHA-512 commitments. Checked sharing also relies
//! on SHA-256 for hiding and binding. Both hashes are modelled as random oracles.
//!
//! With two parties, `t = 0`. Each party holds the key and all values in the clear.
//! In this simulation all owners outside the party set draw from one generator. Real owners
//! must each use an independent generator.
//!
//! A run then ends with the right result or stops, except with a probability of at most `3/p` for
//! each check, about `2^-59`, and `1/p` for each zero test. It gives no fairness: at the last open
//! the corrupted parties can learn the result and withhold it from the others.
//!
//! The construction follows the honest-majority compiler of Chida et al. (CRYPTO 2018): MACs from
//! ordinary multiplications, which a corrupted party can only shift, and one random linear
//! combination that checks a whole batch.
//!
//! ## What a corrupted party can do at each step
//!
//! Each owner uses the checked sharing of the `vss` module. It broadcasts commitments
//! and sends private rows and salts in round one. Receivers broadcast verdicts in round
//! two. For one to `t` complaints, a third round publishes the complainants' rows and
//! salts for everyone to check. A complaint alone cannot stop an honest owner's sharing.
//! An absent or wrongly sized commitment list, too many complaints or a missing or invalid
//! answer implicates the owner. Each receiver withholding a verdict is named as well.
//! On acceptance, the honest parties hold points of one polynomial of degree at most
//! `t`. A corrupt owner can still share a wrong value consistently.
//!
//! | Step | What a corrupted party can still do | Why that does not help |
//! |---|---|---|
//! | Key `[α] = Σ_i [α_i]` | choose its own `α_i` | an honest `α_i` is uniform, and `t` shares say nothing about it; so `α` is uniform and unknown |
//! | Input `[x]` | share another input, if it is the owner | this is a choice of input; where an input has to be a bit, the parties check that it is |
//! | MAC `[α·x] = reduce([α]·[x])` | shift the MAC by an amount that it knows | the check covers every value that is used in a gate or opened |
//! | Masks `[r] = Σ_i [r_i]` | choose its own `r_i` | as for the key |
//! | Gate: `[x·y]` and `[αx·y]` | shift each of the two products by an amount that it knows, by re-sharing a wrong number | shifts `δ_v`, `δ_m` pass only if `δ_m = α·δ_v`, which means guessing `α` |
//! | Check: coin | choose its seed before it sees the others', or not reveal it | one honest seed makes the coin uniform; a missing reveal ends the run |
//! | Check: the reduction of `s·σ` | shift the product | a failing check opens `s·σ` plus the shift, which is zero only if it guessed `s·σ`, and `s` is uniform and unknown |
//! | Any open | send a wrong share | the `t + 1` honest shares fix the polynomial, so a wrong share is always seen |
//! | Shuffle | choose its own permutation | the permutation of one honest party makes the composition uniform |
//!
//! The mask of the check gets its MAC *before* the coin is tossed. In the other order a corrupted
//! party could shift that MAC so that it cancels a known error in the batch.
//!
//! ## A mask that is zero
//!
//! The equality test opens `(a − b)·r`, so a mask `r = 0` makes any two values look equal. MACs do
//! not help against a mask that was zero from the start. Here nobody can bring that about. An
//! accepted sharing fixes the number of the party that made it. A corrupted party holds `t` shares
//! of the honest numbers at that moment, and these are independent of the numbers. So `r` is
//! hidden under the sharing assumptions above, and `r = 0` has probability `1/p`
//! for each mask, the size of the error that the check has anyway. That is why there is no zero
//! test on the mask. After the toss, `r` is an operand of a gate, so changing it fails the check.
//!
//! ## The shuffle
//!
//! Each of the parties `1..=t + 1` in turn chooses a random permutation, computes the control bits
//! of a Waksman network for it, and shares the bits. The parties check that they are bits, by
//! opening `b² − b` for each, which is zero for a bit and otherwise shows only what the owner of
//! `b` knows. Then they apply the networks one after the other. A switch with bit `b` computes
//! `d = b·(y − x)` and returns `x + d` and `y − d`, for each value of the two rows.
//!
//! So the shuffle is a sequence of gates, and the check that covers gates covers it. A Waksman
//! network returns a permutation of its input for *every* choice of control bits. Therefore the
//! output is a permutation of the input, with whole rows moved, whatever the corrupted parties
//! chose. One of the `t + 1` parties is honest, so the composition is uniform and unknown to the
//! others. Each switch adds a fresh share to one row and subtracts it from the other. Each
//! party's shares therefore keep the same sum in each column. This tells the corrupted parties
//! nothing extra when the column opens. Each opened value and the `t` shares they already hold
//! fix its degree-`t` polynomial, so they can already compute every share of the column.
//!
//! The resharing shuffle of [`crate::prss`] needs fewer sharings. It is not used here: its groups
//! need replicated seeds that agree and that a dealer hands out, and their number is `C(n, t)`.
//!
//! ## Why not replicated seeds
//!
//! [`crate::prss`] makes masks without messages. But its seeds come from a simulated trusted
//! setup, which would keep a dealer, it cannot share a party's own input, and it stops at nine
//! parties. The toss needs no setup and works up to [`crate::coin_toss::MAX_VSS_PARTIES`] parties. The price is
//! communication: each value that a party shares costs `O(n²)` field elements.
//!
//! ## What this does not give
//!
//! - **No true inputs.** An owner can share any value. Binding inputs to signed data is a separate
//!   problem.
//! - **No guaranteed completion.** One corrupted party can stop a run. Checked sharing
//!   attributes its aborts, but a failed MAC check need not identify a culprit.
//! - **No network.** All parties run in one process, which also stands in for the channels.
//! - **No external review (sq-qhy4).** The randomness source is still refused by
//!   [`crate::randomness::DistributedRandomness::require_deployable`], and the registry still
//!   reports the semi-honest paths that the backend routes to.

use crate::auth_join::MAX_PENDING_OPERANDS;
use crate::authenticated::{auth_add, auth_sub, AuthenticatedShare, MacKey};
use crate::coin::{Challenge, CoinContext, CoinParty, CoinWire, IdealBroadcast};
use crate::coin_toss::{toss, CoinTossRandomness};
use crate::field::Fp;
use crate::oblivious::WaksmanNetwork;
use crate::partial::MpcError;
use crate::randomness::require_canonical_sharing;
use crate::shamir::{lagrange_zero_weights, mul_shares_raw, MacSession, Share, ShareVec};
use crate::vss::{self, IdealWire, Owner, VssParams, Wire};
use zeroize::Zeroizing;

/// Where a [`MacSession`] gets everything that parties cannot compute alone: the trusted dealer,
/// or the parties together.
pub(crate) trait MacSource: Sized {
    /// What the source itself knows of the MAC key: `α` for a dealer, nothing otherwise.
    type KnownKey: zeroize::Zeroize;

    /// Whether an input is shared by somebody who is trusted to follow the protocol. If not, an
    /// input that has to be a bit must be checked.
    const OWNERS_ARE_TRUSTED: bool;

    /// The party count `n` and the threshold `t`.
    fn party_set(&self) -> (usize, usize);

    /// A sharing of a fresh key.
    fn share_mac_key(&mut self) -> Result<(Self::KnownKey, ShareVec), MpcError>;

    /// Sharings of the owner's `values`, each with its MAC.
    fn share_inputs(
        &mut self,
        known: &Self::KnownKey,
        key: &MacKey,
        owner: Option<u64>,
        values: &[Fp],
    ) -> Result<Vec<(ShareVec, ShareVec)>, MpcError>;

    /// Sharings of `count` random values, each with its MAC, for masking zero tests.
    fn share_masks(
        &mut self,
        known: &Self::KnownKey,
        key: &MacKey,
        count: usize,
    ) -> Result<Vec<(ShareVec, ShareVec)>, MpcError>;

    /// A sharing of a uniform value `ρ` with its MAC, for the check.
    fn share_check_mask(
        &mut self,
        known: &Self::KnownKey,
        key: &MacKey,
    ) -> Result<(ShareVec, ShareVec), MpcError>;

    /// A sharing of a random value `s`, for the zero test at the end of the check.
    fn share_sigma_mask(&mut self) -> Result<ShareVec, MpcError>;

    /// Reduce product sharings of degree `2t` to fresh sharings of degree `t`.
    fn reduce<const K: usize>(
        &mut self,
        products: [ShareVec; K],
    ) -> Result<[ShareVec; K], MpcError>;

    /// Toss the public coin of one check.
    fn toss_coin(&mut self, context: CoinContext) -> Result<Challenge, MpcError>;

    /// [`MacSession::shuffle_rows`].
    fn shuffle_rows(
        session: &mut MacSession<'_, Self>,
        rows: Vec<Vec<AuthenticatedShare>>,
    ) -> Result<Vec<Vec<AuthenticatedShare>>, MpcError>;
}

/// The protocol step that a checked sharing belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Step {
    /// One party's number for the MAC key.
    Key,
    /// An owner's input, or a party's control bits.
    Input,
    /// One party's number for a mask.
    Mask,
    /// One party's shares of products, re-shared in a degree reduction.
    Reshare,
}

/// The channels between the parties of a session. [`HonestChannel`] changes nothing. The tests
/// replace what corrupted parties send.
pub(crate) trait Channel {
    /// The messages of one checked sharing by `owner`. A corrupted owner may first change the
    /// `values` that it shares. For [`Step::Key`] and [`Step::Mask`] that list is empty, because
    /// there each party's own generator draws its numbers.
    fn sharing(
        &mut self,
        _step: Step,
        _owner: Option<u64>,
        _values: &mut Vec<Fp>,
    ) -> Box<dyn Wire> {
        Box::new(IdealWire)
    }

    /// The broadcasts of one coin toss.
    fn coin(&mut self) -> Box<dyn CoinWire> {
        Box::new(IdealBroadcast)
    }
}

/// Channels on which every party follows the protocol.
pub(crate) struct HonestChannel;

impl Channel for HonestChannel {}

impl CoinTossRandomness {
    /// Start a session with MACs whose key, masks, input sharings and re-sharings come from the
    /// parties. The module docs of [`crate::joint_mac`] say what holds against whom.
    ///
    /// # Errors
    ///
    /// If the parties reject a sharing of the key. A failed session cannot be used again.
    pub fn new_mac_session(&mut self) -> Result<MacSession<'_, Self>, MpcError> {
        MacSession::begin(self)
    }

    /// `owner` shares `values`, and the parties check the sharing. `None` is an owner that is not
    /// one of the parties.
    fn deal(
        &mut self,
        step: Step,
        owner: Option<u64>,
        values: &[Fp],
    ) -> Result<Vec<ShareVec>, MpcError> {
        let mut sharings = Vec::with_capacity(values.len());
        for chunk in values.chunks(VssParams::max_values(self.n)) {
            let params = VssParams::new(self.n, chunk.len(), owner)?;
            let mut chunk = Zeroizing::new(chunk.to_vec());
            let mut wire = self.channel.sharing(step, owner, &mut chunk);
            let generator = match owner {
                Some(party) => &mut self.parties[party as usize - 1],
                None => &mut self.holder,
            };
            let owner = Owner::new(params, &chunk, generator.as_mut())?;
            sharings.extend(vss::run(&owner, wire.as_mut())?);
        }
        Ok(sharings)
    }

    /// `count` uniform values that no `t` parties know: the sums of one number from each party.
    fn toss_masks(&mut self, step: Step, count: usize) -> Result<Vec<ShareVec>, MpcError> {
        let mut masks = Vec::with_capacity(count);
        while masks.len() < count {
            let next = (count - masks.len()).min(VssParams::max_values(self.n));
            let channel = &mut self.channel;
            masks.extend(toss(next, &mut self.parties, &mut |party| {
                channel.sharing(step, Some(party), &mut Vec::new())
            })?);
        }
        Ok(masks)
    }

    /// Reduce products of degree `2t`: each of the parties `1..=2t + 1` re-shares its shares of
    /// them, and everybody adds up the re-sharings with the public weights that interpolate at
    /// zero.
    fn reduce_all(&mut self, products: &[ShareVec]) -> Result<Vec<ShareVec>, MpcError> {
        for product in products {
            require_canonical_sharing(product, self.n)?;
        }
        let points: Vec<u64> = (1..=2 * self.t as u64 + 1).collect();
        let mut reduced: Vec<ShareVec> = products
            .iter()
            .map(|product| {
                let zero = |s: &Share| Share {
                    x: s.x,
                    y: Fp::zero(),
                };
                product.iter().map(zero).collect()
            })
            .collect();
        for (&party, weight) in points.iter().zip(lagrange_zero_weights(&points)) {
            let own: Vec<Fp> = products.iter().map(|p| p[party as usize - 1].y).collect();
            let own = Zeroizing::new(own);
            let reshared = self.deal(Step::Reshare, Some(party), &own)?;
            for (out, sharing) in reduced.iter_mut().zip(&reshared) {
                for (sum, share) in out.iter_mut().zip(sharing) {
                    sum.y = sum.y.add(weight.mul(share.y));
                }
            }
        }
        Ok(reduced)
    }

    /// Pair each sharing with its MAC, `reduce([α]·[x])`.
    fn authenticate(
        &mut self,
        key: &MacKey,
        values: Vec<ShareVec>,
    ) -> Result<Vec<(ShareVec, ShareVec)>, MpcError> {
        let products = values
            .iter()
            .map(|value| mul_shares_raw(key.alpha_shares(), value))
            .collect::<Result<Vec<_>, _>>()?;
        let macs = self.reduce_all(&products)?;
        Ok(values.into_iter().zip(macs).collect())
    }
}

/// A source that promised one sharing returned none.
fn nothing_shared() -> MpcError {
    MpcError::Protocol("joint randomness: a toss returned no sharing".into())
}

/// The parties together as a source: nobody knows `α`, a mask or the permutation.
impl MacSource for CoinTossRandomness {
    type KnownKey = ();
    const OWNERS_ARE_TRUSTED: bool = false;

    fn party_set(&self) -> (usize, usize) {
        (self.n, self.t)
    }

    fn share_mac_key(&mut self) -> Result<((), ShareVec), MpcError> {
        let mut key = self.toss_masks(Step::Key, 1)?;
        Ok(((), key.pop().ok_or_else(nothing_shared)?))
    }

    fn share_inputs(
        &mut self,
        _known: &(),
        key: &MacKey,
        owner: Option<u64>,
        values: &[Fp],
    ) -> Result<Vec<(ShareVec, ShareVec)>, MpcError> {
        let shared = self.deal(Step::Input, owner, values)?;
        self.authenticate(key, shared)
    }

    fn share_masks(
        &mut self,
        _known: &(),
        key: &MacKey,
        count: usize,
    ) -> Result<Vec<(ShareVec, ShareVec)>, MpcError> {
        let masks = self.toss_masks(Step::Mask, count)?;
        self.authenticate(key, masks)
    }

    fn share_check_mask(
        &mut self,
        known: &(),
        key: &MacKey,
    ) -> Result<(ShareVec, ShareVec), MpcError> {
        let mut mask = self.share_masks(known, key, 1)?;
        mask.pop().ok_or_else(nothing_shared)
    }

    fn share_sigma_mask(&mut self) -> Result<ShareVec, MpcError> {
        let mut mask = self.toss_masks(Step::Mask, 1)?;
        mask.pop().ok_or_else(nothing_shared)
    }

    fn reduce<const K: usize>(
        &mut self,
        products: [ShareVec; K],
    ) -> Result<[ShareVec; K], MpcError> {
        // `reduce_all` returns as many sharings as it is given.
        self.reduce_all(&products)?
            .try_into()
            .map_err(|_| nothing_shared())
    }

    fn toss_coin(&mut self, context: CoinContext) -> Result<Challenge, MpcError> {
        let parties = self
            .parties
            .iter_mut()
            .enumerate()
            .map(|(index, rng)| CoinParty::new(context, index, rng.as_mut()))
            .collect();
        crate::coin::toss_between(parties, self.channel.coin().as_mut())
    }

    fn shuffle_rows(
        session: &mut MacSession<'_, Self>,
        mut rows: Vec<Vec<AuthenticatedShare>>,
    ) -> Result<Vec<Vec<AuthenticatedShare>>, MpcError> {
        let width = rows.first().map_or(0, Vec::len);
        if rows.iter().any(|row| row.len() != width) {
            return Err(MpcError::Protocol(
                "joint shuffle: the rows differ in length".into(),
            ));
        }
        if rows.len() <= 1 {
            return Ok(rows);
        }
        let network = WaksmanNetwork::try_new(rows.len())?;
        // Every party shares its bits before any network is applied, and one check covers them.
        let mut passes = Vec::new();
        for party in 1..=session.source().t + 1 {
            let bits = session.source().choose_control_bits(party, &network)?;
            passes.push(session.share_inputs(Some(party as u64), &bits)?);
        }
        session.require_bits(&passes.concat())?;
        for bits in passes {
            for (switch, bit) in network.switches().iter().zip(&bits) {
                let mut top = std::mem::take(&mut rows[switch.a]);
                let mut bottom = std::mem::take(&mut rows[switch.b]);
                for (x, y) in top.iter_mut().zip(&mut bottom) {
                    let d = session.auth_mul(bit, &auth_sub(y, x)?)?;
                    (*x, *y) = (auth_add(x, &d)?, auth_sub(y, &d)?);
                    session.mac_check_when_pending_exceeds(MAX_PENDING_OPERANDS)?;
                }
                rows[switch.a] = top;
                rows[switch.b] = bottom;
            }
        }
        Ok(rows)
    }
}

#[allow(private_bounds)]
impl<S: MacSource> MacSession<'_, S> {
    /// Check that inputs shared by owners who are not trusted are bits. With a dealer there is
    /// nothing to check. Call it before opening anything that depends on them.
    pub(crate) fn require_owned_bits(
        &mut self,
        bits: &[AuthenticatedShare],
    ) -> Result<(), MpcError> {
        if S::OWNERS_ARE_TRUSTED {
            return Ok(());
        }
        self.require_bits(bits)
    }

    /// Open `b² − b` for each of `bits`, and stop unless all are zero.
    ///
    /// Use it on inputs only: for a value that is not a bit, the open shows `b² − b`, which the
    /// owner of `b` knows already.
    fn require_bits(&mut self, bits: &[AuthenticatedShare]) -> Result<(), MpcError> {
        let mut excess = Vec::with_capacity(bits.len());
        for bit in bits {
            excess.push(auth_sub(&self.auth_mul(bit, bit)?, bit)?);
            self.mac_check_when_pending_exceeds(MAX_PENDING_OPERANDS)?;
        }
        let opened = self.mac_check_and_open(&excess)?;
        if opened.iter().any(|&e| e != Fp::zero()) {
            self.abort();
            return Err(MpcError::Tampered {
                detail: "an input that has to be made of bits was shared with a value other than \
                         0 or 1; aborting"
                    .into(),
                cheaters: Vec::new(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::auth_compare::*;
    use crate::auth_disclose::*;
    use crate::auth_join::*;
    use crate::batched::RowBinding;
    use crate::coin::Seed;
    use crate::join::{BatchedHiddenInput, HiddenValueJoin};
    use crate::oblivious_join::OutputSlot;
    use crate::partial::HolderId;
    use crate::randomness::DistributedRandomness;
    use crate::rng::{InsecureTestRng, MpcRng};
    use crate::robust::reconstruct_strict;
    use crate::shamir::{dealer_mints, OpenSite, ShamirBackend};
    use crate::vss::exact::{first_share, Deviation};
    use crate::vss::Row;
    use oxrdf::{Literal, Variable};
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;
    use Step::{Input, Key, Mask, Reshare};

    type Session<'a> = MacSession<'a, CoinTossRandomness>;

    /// Everything that passes the channel, in order.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Event {
        /// A checked sharing: its step, its owner, and the length of the list of values.
        Sharing(Step, Option<u64>, usize),
        Coin,
    }

    /// What corrupted parties do at one event.
    #[derive(Clone, Copy, Debug)]
    enum Attack {
        /// The owner consistently shares another value: it adds the number to the value at
        /// this index.
        Shift(usize, Fp),
        /// A wrong message in the sharing.
        Message(Deviation),
        /// This party commits to its seed and does not reveal it.
        NoReveal(usize),
        /// This party reveals another seed than it committed to.
        WrongReveal(usize),
    }

    /// Channels that write down the events and carry out attacks, by event index.
    struct Corrupted {
        log: Rc<RefCell<Vec<Event>>>,
        attacks: Vec<(usize, Attack)>,
    }

    impl Corrupted {
        fn next(&mut self, event: Event) -> Vec<Attack> {
            let mut log = self.log.borrow_mut();
            log.push(event);
            self.attacks
                .iter()
                .filter(|(at, _)| at + 1 == log.len())
                .map(|&(_, attack)| attack)
                .collect()
        }
    }

    impl Channel for Corrupted {
        fn sharing(
            &mut self,
            step: Step,
            owner: Option<u64>,
            values: &mut Vec<Fp>,
        ) -> Box<dyn Wire> {
            let mut wire: Box<dyn Wire> = Box::new(IdealWire);
            for attack in self.next(Event::Sharing(step, owner, values.len())) {
                match attack {
                    Attack::Shift(i, by) => values[i] = values[i].add(by),
                    Attack::Message(deviation) => wire = Box::new(deviation),
                    other => panic!("{other:?} is no attack on a sharing"),
                }
            }
            wire
        }

        fn coin(&mut self) -> Box<dyn CoinWire> {
            match self.next(Event::Coin)[..] {
                [] => Box::new(IdealBroadcast),
                [attack] => Box::new(CorruptedCoin(attack)),
                _ => panic!("one attack on a coin at a time"),
            }
        }
    }

    struct CorruptedCoin(Attack);

    impl CoinWire for CorruptedCoin {
        fn reveal(&mut self, party: usize, mut message: Seed) -> Option<Seed> {
            match self.0 {
                Attack::NoReveal(p) if p == party => None,
                Attack::WrongReveal(p) if p == party => {
                    message[0] ^= 1;
                    Some(message)
                }
                _ => Some(message),
            }
        }
    }

    fn source(n: usize, seed: u64) -> CoinTossRandomness {
        CoinTossRandomness::new_seeded(n, seed).unwrap()
    }

    /// Record the messages of a run, including those before the session starts.
    pub(crate) fn record(source: &mut CoinTossRandomness) -> Rc<RefCell<Vec<Event>>> {
        record_with(source, &[])
    }

    fn record_with(
        source: &mut CoinTossRandomness,
        attacks: &[(usize, Attack)],
    ) -> Rc<RefCell<Vec<Event>>> {
        let log = Rc::new(RefCell::new(Vec::new()));
        source.channel = Box::new(Corrupted {
            log: log.clone(),
            attacks: attacks.to_vec(),
        });
        log
    }

    /// Run `protocol` on a new session while the corrupted parties carry out `attacks`.
    fn play<T>(
        mut source: CoinTossRandomness,
        attacks: &[(usize, Attack)],
        protocol: impl Fn(&mut Session) -> Result<T, MpcError>,
    ) -> (Result<T, MpcError>, Vec<Event>) {
        let log = record_with(&mut source, attacks);
        let result = source
            .new_mac_session()
            .and_then(|mut session| protocol(&mut session));
        let log = log.borrow().clone();
        (result, log)
    }

    /// The deviation was found. A decoding error would not count: it would mean that a wrong
    /// value had been opened.
    fn is_abort<T>(result: &Result<T, MpcError>) -> bool {
        match result {
            Err(MpcError::MacCheckFailed { .. } | MpcError::Tampered { .. }) => true,
            Err(MpcError::Protocol(m)) => m.starts_with("coin toss: party"),
            _ => false,
        }
    }

    /// A payload cell for each row; an empty string stands for an unbound cell.
    fn input(name: &str, rows: &[(u64, &str)]) -> BatchedHiddenInput {
        let rows = rows
            .iter()
            .map(|&(key, cell)| {
                let cell = (!cell.is_empty()).then(|| Literal::new_simple_literal(cell).into());
                (Fp::new(key), vec![cell])
            })
            .collect();
        let vars = vec![Variable::new_unchecked(name)];
        BatchedHiddenInput::new(HolderId::new(name), vars, rows, RowBinding::Positional).unwrap()
    }

    /// Every protocol that runs on the session, with its result as text.
    #[derive(Clone, Copy, Debug)]
    enum Protocol {
        Equal(u64, u64),
        Greater(u64, u64),
        Disclose(u64, u64),
        /// Two candidate pairs with these keys on the left; the keys on the right are 7 and 9.
        Join(MatchBits, [u64; 2]),
    }

    const PROTOCOLS: [Protocol; 5] = [
        Protocol::Equal(5, 6),
        Protocol::Greater(9, 8),
        Protocol::Disclose(9, 8),
        Protocol::Join(MatchBits::Opened, [7, 8]),
        Protocol::Join(MatchBits::Secret, [7, 8]),
    ];

    impl Protocol {
        fn run(self, session: &mut Session) -> Result<String, MpcError> {
            let (n, t) = session.source().party_set();
            match self {
                Protocol::Equal(a, b) => {
                    equal_in_session(session, Fp::new(a), Fp::new(b)).map(|v| v.to_string())
                }
                Protocol::Greater(a, b) => {
                    greater_than_in_session(session, Fp::new(a), Fp::new(b)).map(|v| v.to_string())
                }
                Protocol::Disclose(sum, threshold) => {
                    // Any sharing will do. The one of a constant needs no messages.
                    let sum = session.auth_const_sharing(Fp::new(sum));
                    threshold_over_sum_in_session(session, sum.value_shares(), threshold)
                        .map(|v| v.to_string())
                }
                Protocol::Join(mode, [k0, k1]) => {
                    let (left, right) = (
                        input("a", &[(k0, "x"), (k1, "y")]),
                        input("b", &[(7, "u"), (9, "v")]),
                    );
                    let plan = JointPlan::decide((n, t), &left, &right, 3)?;
                    let slots = joint_join_in_session(session, &plan, mode)?;
                    let rows: BTreeSet<String> = slots
                        .iter()
                        .filter(|s| **s != OutputSlot::Dummy)
                        .map(|s| format!("{s:?}"))
                        .collect();
                    Ok(format!("{rows:?}"))
                }
            }
        }
    }

    /// Everything that party `c` can do wrong at `event`, except choosing its own numbers.
    /// An owner that is no party is corrupted together with `c`.
    fn deviations(event: Event, c: u64, n: u64) -> Vec<Attack> {
        use Deviation::*;
        // Some honest party.
        let h = c % n + 1;
        match event {
            Event::Coin => {
                let c = c as usize - 1;
                vec![Attack::NoReveal(c), Attack::WrongReveal(c)]
            }
            Event::Sharing(step, owner, values) => {
                let mut messages = vec![Complaint(c), NoVerdict(c)];
                if owner.is_none() || owner == Some(c) {
                    messages.extend([WrongRow(h), LongRow(h), NoRow(h), WrongSalt(h)]);
                    messages.extend([NoCommitments, WrongCommitment, NoAnswer(h), WrongAnswer(h)]);
                }
                let mut attacks: Vec<Attack> = messages.into_iter().map(Attack::Message).collect();
                if step == Reshare && owner == Some(c) {
                    attacks.push(Attack::Shift(0, Fp::one()));
                    attacks.push(Attack::Shift(values - 1, Fp::new(77)));
                }
                attacks
            }
        }
    }

    /// One corrupted party deviates once. All messages of the equality test are tried, and a
    /// sample of those of the longer protocols, which repeat the same steps. Every deviation
    /// ends the run, unless the owner's answer repairs the sharing or it changes only a number
    /// that nobody uses. The result is then the honest one.
    #[test]
    fn a_deviation_at_any_message_aborts_or_is_repaired() {
        for n in [3, 4, 5] {
            for protocol in PROTOCOLS {
                let (honest, log) = play(source(n, 1), &[], |s| protocol.run(s));
                let honest = honest.unwrap();
                let all: Vec<(usize, Attack)> = log
                    .iter()
                    .enumerate()
                    .flat_map(|(at, &event)| {
                        (1..=n as u64).flat_map(move |c| {
                            deviations(event, c, n as u64)
                                .into_iter()
                                .map(move |a| (at, a))
                        })
                    })
                    .collect();
                // Keep the first two examples of each kind at each step, then
                // sample across the whole run. Only re-sharings admit a shift
                // here. Owners choosing inputs, masks or keys are tested separately.
                let stride = match protocol {
                    Protocol::Equal(..) => 1,
                    _ => (all.len() / 110).max(1),
                };
                let mut seen = std::collections::HashMap::new();
                let mut unused = 0;
                for (index, &attack) in all.iter().enumerate() {
                    use std::mem::discriminant;
                    let step = match log[attack.0] {
                        Event::Coin => None,
                        Event::Sharing(step, ..) => Some(discriminant(&step)),
                    };
                    let message = match attack.1 {
                        Attack::Message(d) => Some(discriminant(&d)),
                        _ => None,
                    };
                    let kind = (step, discriminant(&attack.1), message);
                    let count = seen.entry(kind).or_insert(0);
                    *count += 1;
                    if *count > 2 && !index.is_multiple_of(stride) {
                        continue;
                    }
                    let (result, _) = play(source(n, 1), &[attack], |s| protocol.run(s));
                    if matches!(attack.1, Attack::Message(d) if d.is_repaired()) {
                        assert_eq!(result.unwrap(), honest, "n={n} {protocol:?} {attack:?}");
                        continue;
                    }
                    if !is_abort(&result) {
                        assert!(
                            matches!(attack.1, Attack::Shift(..)),
                            "n={n} {protocol:?} {attack:?}: {result:?}"
                        );
                        assert_eq!(result.unwrap(), honest, "n={n} {protocol:?} {attack:?}");
                        match protocol {
                            // With open match bits nobody reads the payload of a row without a
                            // match. Here that is the second row of each side. Its last limb
                            // is the last of the four values that get a MAC together.
                            Protocol::Join(MatchBits::Opened, _) => {
                                let coin = log.iter().position(|e| *e == Event::Coin).unwrap();
                                assert!(attack.0 < coin, "{attack:?}");
                                assert!(matches!(log[attack.0], Event::Sharing(Reshare, _, 4)));
                                assert!(matches!(attack.1, Attack::Shift(3, _)));
                            }
                            _ => unused += 1,
                        }
                    }
                }
                // The comparisons compute one last "equal so far" that nobody reads.
                assert!(unused <= 2, "{unused}");
                if matches!(protocol, Protocol::Equal(..)) {
                    assert_eq!(unused, 0);
                }
            }
        }
    }

    /// A party that sends a wrong share at an open ends the run.
    #[test]
    fn a_wrong_share_at_an_open_aborts() {
        fn wrong(shares: &[Share]) -> Vec<Share> {
            let mut shares = shares.to_vec();
            shares[1].y = shares[1].y.add(Fp::one());
            shares
        }
        for n in [3, 4, 5] {
            for protocol in PROTOCOLS {
                for site in [
                    OpenSite::MaskedCombination,
                    OpenSite::MaskedSigma,
                    OpenSite::Value,
                ] {
                    let (result, _) = play(source(n, 2), &[], |s| {
                        s.lie = Some((site, wrong));
                        protocol.run(s)
                    });
                    assert!(is_abort(&result), "n={n} {protocol:?} {site:?}: {result:?}");
                }
            }
        }
    }

    /// Two of five parties shift the value and the MAC of the same gate. That passes only if
    /// the shifts fit the key, which the parties do not know. With the key it would pass.
    #[test]
    fn coordinated_shifts_need_the_key() {
        let equal = |s: &mut Session| equal_in_session(s, Fp::new(5), Fp::new(5));
        let (_, log) = play(source(5, 3), &[], equal);
        let alpha = {
            let mut source = source(5, 3);
            let session = source.new_mac_session().unwrap();
            reconstruct_strict(&session.alpha_shares_for_test(), 2).unwrap()
        };
        // The gate `(a − b)·r` is the only one that re-shares two products at once.
        let of = |party| {
            let event = Event::Sharing(Reshare, Some(party), 2);
            assert_eq!(log.iter().filter(|e| **e == event).count(), 1);
            log.iter().position(|e| *e == event).unwrap()
        };
        let weights = lagrange_zero_weights(&[1, 2, 3, 4, 5]);
        let shift = Fp::new(1234);
        let shifts = |key: Fp| {
            let mac = shift.mul(weights[0]).mul(key).mul(weights[1].inv());
            [
                (of(1), Attack::Shift(0, shift)),
                (of(2), Attack::Shift(1, mac)),
            ]
        };
        for guess in [Fp::zero(), Fp::one(), alpha.add(Fp::one()), alpha.neg()] {
            assert!(is_abort(&play(source(5, 3), &shifts(guess), equal).0));
        }
        // The equal values look different: the attack works, and only the key was missing.
        assert!(!play(source(5, 3), &shifts(alpha), equal).0.unwrap());
    }

    /// All messages of an equality test, in order. The mask of the check and its MAC come
    /// before the coin, and no input comes after an open.
    #[test]
    fn the_messages_of_an_equality_test() {
        let (_, log) = play(source(3, 4), &[], |s| {
            equal_in_session(s, Fp::new(5), Fp::new(6))
        });
        let by_all = |step, values| (1..=3).map(move |p| Event::Sharing(step, Some(p), values));
        let mut expected: Vec<Event> = by_all(Key, 0).collect();
        for _ in 0..2 {
            expected.push(Event::Sharing(Input, None, 1));
            expected.extend(by_all(Reshare, 1));
        }
        // The mask, its MAC, and the gate.
        expected.extend(by_all(Mask, 0).chain(by_all(Reshare, 1)));
        expected.extend(by_all(Reshare, 2));
        // The check: its mask, that mask's MAC, the coin, the second mask, the product.
        expected.extend(by_all(Mask, 0).chain(by_all(Reshare, 1)));
        expected.push(Event::Coin);
        expected.extend(by_all(Mask, 0).chain(by_all(Reshare, 1)));
        assert_eq!(log, expected);
    }

    /// The holders share everything before the first coin, so no payload can depend on a match.
    #[test]
    fn a_join_takes_no_input_after_the_first_check() {
        for mode in [MatchBits::Opened, MatchBits::Secret] {
            let protocol = Protocol::Join(mode, [7, 8]);
            let (_, log) = play(source(3, 5), &[], |s| protocol.run(s));
            let coin = log.iter().position(|e| *e == Event::Coin).unwrap();
            let last = log
                .iter()
                .rposition(|e| matches!(e, Event::Sharing(Input, None, _)));
            assert!(last.unwrap() < coin);
        }
    }

    /// The messages and the opens depend on public sizes only. The disclosure is left out: its
    /// gates follow the bits of a masked sum, which is opened and uniform.
    #[test]
    fn the_pattern_does_not_depend_on_secrets() {
        use MatchBits::{Opened, Secret};
        use Protocol::{Equal, Greater, Join};
        for (one, other) in [
            (Equal(5, 5), Equal(5, 6)),
            (Greater(0, 0), Greater((1 << 60) - 1, 1)),
            // The number of matches is public here, and which pair matches is opened.
            (Join(Opened, [7, 8]), Join(Opened, [8, 9])),
            (Join(Secret, [7, 9]), Join(Secret, [1, 2])),
        ] {
            let pattern = |protocol: Protocol| {
                play(source(3, 6), &[], |s| {
                    protocol.run(s)?;
                    Ok(s.values_checked_and_opened_for_test())
                })
            };
            let ((a, a_log), (b, b_log)) = (pattern(one), pattern(other));
            assert_eq!(a.unwrap(), b.unwrap());
            assert_eq!(a_log, b_log);
        }
    }

    /// The results are those of the entry points with a dealer, and no dealer is created.
    #[test]
    fn honest_runs_agree_with_the_dealer_and_create_none() {
        type Joined = Result<crate::partial::PartialResult, MpcError>;
        type Sides<'a> = (&'a BatchedHiddenInput, &'a BatchedHiddenInput);
        fn with_dealer(mode: MatchBits, b: &ShamirBackend, (l, r): Sides, k: usize) -> Joined {
            match mode {
                MatchBits::Opened => experimental_tamper_evident_batched_join(b, l, r, k),
                MatchBits::Secret => {
                    experimental_tamper_evident_fully_oblivious_batched_join(b, l, r, k)
                }
            }
        }
        fn through(m: MatchBits, p: &mut CoinTossRandomness, (l, r): Sides, k: usize) -> Joined {
            match m {
                MatchBits::Opened => experimental_tamper_evident_batched_join_through(p, l, r, k),
                MatchBits::Secret => {
                    experimental_tamper_evident_fully_oblivious_batched_join_through(p, l, r, k)
                }
            }
        }
        let left = input("a", &[(5, "p"), (6, "q"), (0, ""), (1, "a longer literal")]);
        let right = input("b", &[(5, ""), (7, "r"), (0, "s"), (1, "t")]);
        let empty = (input("a", &[]), input("b", &[]));
        for n in 2..=7 {
            let backend = ShamirBackend::new_seeded(n, 7).unwrap();
            let mut parties = source(n, 7);
            let no_dealer = |run: &mut dyn FnMut()| {
                dealer_mints::reset();
                run();
                assert_eq!(dealer_mints::count(), 0);
            };
            for (a, b) in [(0, 0), (0, 1), (9, 8), ((1 << 60) - 1, (1 << 60) - 1)] {
                let (x, y) = (Fp::new(a), Fp::new(b));
                let shared = parties.vss_own_input(x).unwrap();
                no_dealer(&mut || {
                    let p = &mut parties;
                    let equal = experimental_tamper_evident_equal_through(p, x, y);
                    assert_eq!(equal.unwrap(), a == b);
                    let greater = experimental_tamper_evident_greater_than_through(p, x, y);
                    assert_eq!(greater.unwrap(), a > b);
                    let over = experimental_tamper_evident_threshold_through(p, x, y);
                    assert_eq!(over.unwrap(), a > b);
                });
                let mut disclosed = None;
                no_dealer(&mut || {
                    disclosed = Some(
                        experimental_tamper_evident_disclose_threshold_verdict_through(
                            &mut parties,
                            &shared,
                            b,
                        )
                        .unwrap(),
                    );
                });
                let twin =
                    experimental_tamper_evident_disclose_threshold_verdict(&backend, &shared, b);
                let (disclosed, twin) = (disclosed.unwrap(), twin.unwrap());
                assert_eq!(disclosed.rows, twin.rows);
                assert_eq!(disclosed.vars, twin.vars);
            }
            for mode in [MatchBits::Opened, MatchBits::Secret] {
                for (left, right, bound) in [
                    (&left, &right, 4),
                    (&left, &right, 6),
                    (&empty.0, &empty.1, 0),
                    (&empty.0, &empty.1, 2),
                ] {
                    let expected = with_dealer(mode, &backend, (left, right), bound).unwrap();
                    no_dealer(&mut || {
                        let joined = through(mode, &mut parties, (left, right), bound).unwrap();
                        assert_eq!(joined.vars, expected.vars);
                        assert_eq!(joined.rows, expected.rows, "n={n} bound={bound}");
                        assert_eq!(joined.holder, expected.holder);
                    });
                }
                // The same refusal of a bound that is too small.
                assert!(with_dealer(mode, &backend, (&left, &right), 3).is_err());
                assert!(through(mode, &mut parties, (&left, &right), 3).is_err());
            }
        }
    }

    /// How the last party picks its number for the key or a mask, given the shares that it and its
    /// accomplices hold of the others' numbers.
    #[derive(Clone, Copy, Debug)]
    enum Strategy {
        /// Always zero.
        Zero,
        /// Cancel the sum of the shares that it holds.
        NegateShares,
        /// Cancel the best guess: interpolate as if the numbers had one share less.
        NegateGuess,
        /// Cancel the others' numbers, from shares of `t + 1` parties. Nobody can do this.
        NegateNumbers,
    }

    /// The shares of the current toss that the corrupted parties hold, by receiver, summed over
    /// the owners. `None` once the last party has used them.
    type Seen = Rc<RefCell<Option<Vec<Fp>>>>;

    struct Watch {
        step: Step,
        n: usize,
        receivers: usize,
        seen: Seen,
    }

    impl Channel for Watch {
        fn sharing(&mut self, step: Step, owner: Option<u64>, _: &mut Vec<Fp>) -> Box<dyn Wire> {
            if step != self.step {
                return Box::new(IdealWire);
            }
            if owner == Some(1) {
                *self.seen.borrow_mut() = Some(vec![Fp::zero(); self.receivers]);
            }
            Box::new(Watcher(self.n, self.seen.clone()))
        }
    }

    struct Watcher(usize, Seen);

    impl Wire for Watcher {
        fn row(&mut self, to: u64, message: Row) -> Option<Row> {
            if let Some(seen) = self.1.borrow_mut().as_mut() {
                // The corrupted parties are the last ones: index 0 is party `n`.
                if let Some(sum) = seen.get_mut(self.0 - to as usize) {
                    *sum = sum.add(first_share(&message));
                }
            }
            Some(message)
        }
    }

    /// The generator of the last party. It draws its contribution before anything else.
    struct Steering {
        n: usize,
        strategy: Strategy,
        seen: Seen,
        rng: InsecureTestRng,
    }

    impl MpcRng for Steering {
        fn next_u64(&mut self) -> u64 {
            let Some(shares) = self.seen.borrow_mut().take() else {
                return self.rng.next_u64();
            };
            let shares: Vec<(u64, Fp)> = (1..=self.n as u64).rev().zip(shares).collect();
            let points: Vec<u64> = shares.iter().map(|s| s.0).collect();
            let weights = match self.strategy {
                Strategy::Zero => return 0,
                Strategy::NegateShares => vec![Fp::one(); points.len()],
                _ => lagrange_zero_weights(&points),
            };
            shares
                .iter()
                .zip(weights)
                .fold(Fp::zero(), |acc, (s, w)| acc.sub(s.1.mul(w)))
                .value()
        }
    }

    /// #3534: `t` corrupted parties cannot make the mask of a zero test zero, so they cannot
    /// make two different values look equal. The last party speaks last and uses all that they
    /// hold. The same party succeeds each time if it is given one share more, so the attack is
    /// a real one.
    #[test]
    fn corrupted_parties_cannot_steer_a_mask_to_zero() {
        try_to_steer(Mask);
    }

    #[test]
    fn corrupted_parties_cannot_steer_the_key_to_zero() {
        try_to_steer(Key);
    }

    fn try_to_steer(step: Step) {
        use Strategy::*;
        for n in [3, 4, 5, 7] {
            let t = (n - 1) / 2;
            for strategy in [Zero, NegateShares, NegateGuess, NegateNumbers] {
                let knows_the_numbers = matches!(strategy, NegateNumbers);
                let mut draws = BTreeSet::new();
                for seed in 0..40 {
                    let mut source = source(n, seed);
                    let seen = Seen::default();
                    source.channel = Box::new(Watch {
                        step,
                        n,
                        receivers: t + usize::from(knows_the_numbers),
                        seen: seen.clone(),
                    });
                    source.parties[n - 1] = Box::new(Steering {
                        n,
                        strategy,
                        seen,
                        rng: InsecureTestRng::new(seed),
                    });
                    let mut session = source.new_mac_session().unwrap();
                    let draw = match step {
                        Key => reconstruct_strict(&session.alpha_shares_for_test(), t).unwrap(),
                        Mask => {
                            let mask = session.authenticated_masks(1).unwrap().remove(0);
                            reconstruct_strict(mask.value_shares(), t).unwrap()
                        }
                        _ => unreachable!(),
                    };
                    assert_eq!(draw == Fp::zero(), knows_the_numbers, "n={n} {strategy:?}");
                    draws.insert(draw.value());
                    let looks_equal = equal_in_session(&mut session, Fp::new(1), Fp::new(2));
                    // Even in the control with an extra share, a zero key does not
                    // change the product. Only a zero equality mask does.
                    assert_eq!(looks_equal.unwrap(), step == Mask && knows_the_numbers);
                }
                assert_eq!(draws.len(), if knows_the_numbers { 1 } else { 40 });
            }
        }
    }

    /// A corrupted owner can share another value and nothing else. Where an input has to be a
    /// bit, anything else ends the run before it can leak.
    #[test]
    fn a_corrupted_owner_only_chooses_its_input() {
        let find = |log: &[Event], values: usize| {
            log.iter()
                .position(|e| *e == Event::Sharing(Input, None, values))
                .unwrap()
        };
        let equal = |s: &mut Session| equal_in_session(s, Fp::new(5), Fp::new(6));
        let (honest, log) = play(source(3, 8), &[], equal);
        assert!(!honest.unwrap());
        let other_input = (find(&log, 1), Attack::Shift(0, Fp::one()));
        assert!(play(source(3, 8), &[other_input], equal).0.unwrap());

        let greater = |s: &mut Session| greater_than_in_session(s, Fp::new(4), Fp::new(6));
        let (honest, log) = play(source(3, 8), &[], greater);
        assert!(!honest.unwrap());
        let bits = find(&log, crate::compare::COMPARE_BITS);
        // Another bit is another input: 4 + 8 > 6.
        let set = (bits, Attack::Shift(3, Fp::one()));
        assert!(play(source(3, 8), &[set], greater).0.unwrap());
        for (bit, by) in [(2, Fp::one()), (0, Fp::new(2)), (59, Fp::one().neg())] {
            let no_bit = (bits, Attack::Shift(bit, by));
            let (result, _) = play(source(3, 8), &[no_bit], greater);
            match result {
                Err(MpcError::Tampered { detail, .. }) => assert!(detail.contains("0 or 1")),
                other => panic!("bit {bit}: {other:?}"),
            }
        }
    }

    #[test]
    fn only_a_matching_row_needs_a_decodable_payload() {
        for mode in [MatchBits::Opened, MatchBits::Secret] {
            let run = |s: &mut Session| {
                let result = Protocol::Join(mode, [7, 8]).run(s);
                Ok((result, s.values_checked_and_opened_for_test()))
            };
            let (honest, log) = play(source(3, 21), &[], run);
            let (rows, checks) = honest.unwrap();
            let rows = rows.unwrap();
            // Each side packs two limbs per row. All three tags and all limbs opened.
            assert!(checks.ends_with(&[(3, 3), (12, 12)]));
            let payload = log
                .iter()
                .position(|e| *e == Event::Sharing(Input, None, 4))
                .unwrap();
            // Make the length prefix exceed the space in the row.
            for prefix in [0, 2] {
                let bad = (payload, Attack::Shift(prefix, Fp::new(100)));
                let (result, opened) = play(source(3, 21), &[bad], run).0.unwrap();
                assert_eq!(opened, checks);
                if prefix == 0 {
                    assert!(
                        matches!(result, Err(MpcError::Protocol(m)) if m.contains("length prefix exceeds"))
                    );
                } else {
                    assert_eq!(result.unwrap(), rows);
                }
            }
        }
    }

    #[test]
    fn a_check_inside_the_shuffle_catches_a_changed_switch_before_any_slot_opens() {
        let wide = "x".repeat(600);
        let left = input("a", &[(7, &wide)]);
        let right = input("b", &[(7, "y")]);
        let bound = 16;
        let plan = JointPlan::decide((3, 1), &left, &right, bound).unwrap();
        let run = |s: &mut Session| {
            let result = joint_join_in_session(s, &plan, MatchBits::Secret);
            Ok((
                result,
                s.values_checked_and_opened_for_test(),
                s.most_pending,
            ))
        };
        let coins = |log: &[Event]| log.iter().filter(|e| **e == Event::Coin).count();
        let (honest, log) = play(source(3, 22), &[], run);
        let (slots, checks, pending) = honest.unwrap();
        assert_eq!(slots.unwrap().len(), bound);
        assert_eq!(pending, MAX_PENDING_OPERANDS + 2);
        // Control bits, pending operands, tags, payloads.
        assert_eq!(coins(&log), 4);
        let controls = 2 * WaksmanNetwork::try_new(bound).unwrap().switches().len();
        assert_eq!(checks[0], (controls, controls));
        assert_eq!(checks[1], (0, 0));
        assert_eq!(checks[2], (bound, bound));

        // The first two-product reduction after the control check is the first switch.
        let first = log.iter().position(|e| *e == Event::Coin).unwrap();
        let switch = (first..log.len())
            .find(|&i| log[i] == Event::Sharing(Reshare, Some(1), 2))
            .unwrap();
        let bad = (switch, Attack::Shift(1, Fp::one()));
        let (changed, log) = play(source(3, 22), &[bad], run);
        let (result, opened, pending) = changed.unwrap();
        assert!(matches!(result, Err(MpcError::MacCheckFailed { .. })));
        assert_eq!(pending, MAX_PENDING_OPERANDS + 2);
        assert_eq!(coins(&log), 2);
        assert_eq!(opened, [(controls, controls), (0, 0)]);
    }

    /// The bits of the second operand are checked too, and those of the threshold's secret.
    #[test]
    fn every_owned_bit_is_checked() {
        let greater = |s: &mut Session| greater_than_in_session(s, Fp::new(4), Fp::new(6));
        let threshold = |s: &mut Session| threshold_in_session(s, Fp::new(4), Fp::new(6));
        for (inputs, run) in [
            (
                2,
                &greater as &dyn Fn(&mut Session) -> Result<bool, MpcError>,
            ),
            (1, &threshold),
        ] {
            let (honest, log) = play(source(3, 9), &[], run);
            honest.unwrap();
            let owned: Vec<usize> = (0..log.len())
                .filter(|&i| matches!(log[i], Event::Sharing(Input, None, _)))
                .collect();
            assert_eq!(owned.len(), inputs);
            for at in owned {
                let no_bit = (at, Attack::Shift(17, Fp::new(2)));
                let (result, _) = play(source(3, 9), &[no_bit], run);
                assert!(matches!(result, Err(MpcError::Tampered { .. })));
            }
        }
    }

    /// The guard itself: it lets bits through, stops at anything else, and trusts a dealer.
    #[test]
    fn require_owned_bits_stops_at_a_value_that_is_no_bit() {
        let check = |values: &[Fp]| {
            play(source(3, 15), &[], |s| {
                let shared = s.share_inputs(None, values)?;
                let result = s.require_owned_bits(&shared);
                // A wrong bit ends the session.
                assert_eq!(s.share_inputs(None, &[Fp::one()]).is_err(), result.is_err());
                result
            })
            .0
        };
        assert!(check(&[Fp::zero(), Fp::one()]).is_ok());
        for wrong in [Fp::new(2), Fp::one().neg()] {
            assert!(is_abort(&check(&[Fp::one(), wrong])));
        }
        let mut dealer = ShamirBackend::new_seeded(3, 15).unwrap().dealer();
        let mut session = dealer.new_mac_session();
        let shared = session.share_inputs(None, &[Fp::new(2)]).unwrap();
        session.require_owned_bits(&shared).unwrap();
        assert!(session.values_checked_and_opened_for_test().is_empty());
    }

    /// Share `count` rows `(i, 100 + i)`.
    fn numbered_rows(session: &mut Session, count: u64) -> Vec<Vec<AuthenticatedShare>> {
        (0..count)
            .map(|i| {
                session
                    .share_inputs(None, &[Fp::new(i), Fp::new(100 + i)])
                    .unwrap()
            })
            .collect()
    }

    fn shuffle_and_open(session: &mut Session, count: u64) -> Result<Vec<u64>, MpcError> {
        let rows = numbered_rows(session, count);
        let before = rows.clone();
        let shuffled = session.shuffle_rows(rows)?;
        for row in &shuffled {
            for old in before.iter().flatten() {
                for new in row {
                    assert_ne!(new.value_shares(), old.value_shares());
                    assert_ne!(new.mac_shares(), old.mac_shares());
                }
            }
        }
        let opened = session.mac_check_and_open(&shuffled.concat())?;
        Ok(opened
            .chunks(2)
            .map(|row| {
                assert_eq!(row[1], row[0].add(Fp::new(100)), "a row came apart");
                row[0].value()
            })
            .collect())
    }

    /// The shuffle permutes whole rows and refreshes their shares. One honest party is enough
    /// to reach every order.
    #[test]
    fn the_shuffle_permutes_whole_rows_under_fresh_shares() {
        for (n, count) in [(3, 2), (3, 5), (4, 7), (5, 9)] {
            let (order, _) = play(source(n, 10), &[], |s| shuffle_and_open(s, count));
            let mut order = order.unwrap();
            order.sort_unstable();
            assert_eq!(order, (0..count).collect::<Vec<_>>());
        }
        // Of the two parties that permute, one follows a fixed script.
        for scripted in [0, 1] {
            let mut orders = BTreeSet::new();
            for seed in 0..60 {
                let mut source = source(3, seed);
                source.parties[scripted] = Box::new(InsecureTestRng::new(1));
                orders.insert(play(source, &[], |s| shuffle_and_open(s, 3)).0.unwrap());
            }
            assert_eq!(orders.len(), 6, "party {}", scripted + 1);
        }
    }

    /// A corrupted party may choose any control bits. The output is then still a permutation of
    /// the input. A control value that is not a bit ends the run.
    #[test]
    fn a_corrupted_party_only_chooses_its_permutation() {
        let run = |s: &mut Session| shuffle_and_open(s, 4);
        // Try both signs at every control bit: one of them gives the other bit.
        let (honest, log) = play(source(3, 11), &[], run);
        let honest = honest.unwrap();
        let mut permutations = 0;
        for party in 1..=2 {
            let at = log
                .iter()
                .position(|e| matches!(e, Event::Sharing(Input, Some(p), _) if *p == party))
                .unwrap();
            let Event::Sharing(_, _, switches) = log[at] else {
                unreachable!()
            };
            for i in 0..switches {
                let flips = [Fp::one(), Fp::one().neg()].map(|by| {
                    let (result, _) = play(source(3, 11), &[(at, Attack::Shift(i, by))], run);
                    match result {
                        Ok(mut order) => {
                            assert_ne!(order, honest);
                            order.sort_unstable();
                            assert_eq!(order, [0, 1, 2, 3]);
                            true
                        }
                        Err(e) => {
                            assert!(matches!(e, MpcError::Tampered { .. }), "{e}");
                            false
                        }
                    }
                });
                assert_ne!(flips[0], flips[1]);
                permutations += 1;
            }
        }
        assert_eq!(permutations, 2 * 5);
    }

    /// What the parties learn. The bits of the shuffle are checked as zeros, and the fully
    /// oblivious join opens no match.
    #[test]
    fn only_the_documented_values_are_opened() {
        let opened = |mode| {
            play(source(3, 12), &[], |s| {
                Protocol::Join(mode, [7, 8]).run(s)?;
                Ok(s.values_checked_and_opened_for_test())
            })
            .0
            .unwrap()
        };
        // Three slots take three switches in each of the two networks.
        let secret = opened(MatchBits::Secret);
        let limbs = secret[2].0;
        assert!(limbs > 0 && limbs % 3 == 0);
        assert_eq!(secret, [(6, 6), (3, 3), (limbs, limbs)]);
        let expected = [(2, 2), (6, 6), (3, 3), (limbs, limbs)];
        assert_eq!(opened(MatchBits::Opened), expected);
    }

    /// After a failure the session does nothing any more.
    #[test]
    fn a_failed_step_ends_the_session() {
        // Events 0 to 2 make the key.
        let bad_input = (3, Attack::Message(Deviation::WrongAnswer(1)));
        let (result, log) = play(source(3, 13), &[bad_input], |s| {
            assert!(s.share_inputs(None, &[Fp::one()]).is_err());
            let one = s.auth_const_sharing(Fp::one());
            assert!(s.auth_mul(&one, &one).is_err());
            assert!(s.mac_check_and_open(&[one]).is_err());
            assert!(s.shuffle_rows(Vec::new()).is_err());
            s.authenticated_masks(1)
        });
        assert!(result.is_err());
        assert_eq!(log.len(), 4);
    }

    /// The semi-honest join gives the same rows, so the comparison with the dealer path above
    /// does not compare two wrong results.
    #[test]
    fn a_join_through_the_parties_agrees_with_the_plain_join() {
        let left = input("a", &[(5, "p"), (6, "q"), (8, "")]);
        let right = input("b", &[(5, "r"), (7, "s"), (8, "t")]);
        let plain = HiddenValueJoin::new(ShamirBackend::new_seeded(3, 14).unwrap());
        let expected = plain.batched_join(&left, &right, 4).unwrap().0;
        assert_eq!(expected.rows.len(), 2);
        let joined = experimental_tamper_evident_fully_oblivious_batched_join_through(
            &mut source(3, 14),
            &left,
            &right,
            4,
        );
        assert_eq!(joined.unwrap().rows, expected.rows);
    }
}
