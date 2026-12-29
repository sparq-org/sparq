//! Tamper-evident-with-abort equality test and hidden-value joins: the IT-MAC twins of
//! [`crate::join::HiddenValueJoin::batched_join`] and
//! [`crate::join::HiddenValueJoin::fully_oblivious_batched_join`].
//!
//! ## Why they exist
//!
//! The semi-honest equality test opens `m = (a − b)·r` at degree `2t`. At `n = 2t + 1` that
//! open has no redundant share, so one party that lies about its share chooses `m`, and
//! with it the verdict. Setting the mask `r` to zero, or re-sharing a wrong value in a
//! degree reduction, has the same effect. Reed–Solomon decoding cannot help, because the
//! shares that result are consistent.
//!
//! Here every key, mask, payload limb and product carries a MAC under one session key, and
//! nothing is opened before a batched check has verified it together with both operands of
//! every multiplication so far ([`MacSession::mac_check_and_open`]). Each of those
//! deviations leads to an abort.
//!
//! ## The three entry points
//!
//! - [`experimental_tamper_evident_equal`]: one equality test, which opens its verdict.
//! - [`experimental_tamper_evident_batched_join`]: one masked zero test per candidate pair,
//!   checked and opened one chunk at a time. Opening in chunks reveals nothing more because
//!   every party already learns the verdict for every candidate pair.
//! - [`experimental_tamper_evident_fully_oblivious_batched_join`]: the match bits stay
//!   secret-shared, and only the shuffled output slots are opened. The parties still learn
//!   how many slots are real.
//!
//! ## The secret match bit
//!
//! For `d = a − b` the match bit is `1 − d^(p−1)`, which by Fermat's little theorem is `1`
//! when `d = 0` and `0` otherwise. The semi-honest twin instead shares the bits of both keys
//! and combines one equality per bit. The power takes about half as many multiplications,
//! needs one sharing per key, and is a bit whatever `d` is, so nobody has to show that the
//! bits they dealt were bits. The price is depth: the multiplications form a chain, whose
//! length does not depend on the number of pairs, where the per-bit circuit is a shallow
//! tree. Over a slow network the per-bit circuit can finish sooner.
//!
//! ## The output stage
//!
//! Each slot is a tag and the payload limbs of its row, all with MACs. A slot whose match bit
//! is secret is selected against the public dummy block by one multiplication per limb. The
//! slots are shuffled with their MACs. The tags are checked, opened and classified, and only
//! then are the limbs of **all** slots checked and opened, those of the dummies included.
//! Leaving the dummies out would make a deviation in one candidate's payload abort only when
//! that candidate matches, and the abort would then reveal a match bit.
//!
//! ## Security tier
//!
//! The model and the bound are those of [`MacSession::mac_check_and_open`]: at most `t`
//! static corruptions with `n ≥ 2t + 1`, a trusted dealer, authenticated broadcast, and
//! selective abort. Four limits matter for a join:
//!
//! - **The dealer shares the inputs.** A holder that supplies a wrong key or payload gets the
//!   join of what it supplied. Binding inputs to signed data is a separate problem.
//! - **The dealer picks the masks.** The MACs show that a mask is the one that was dealt, not
//!   that it is nonzero, and a pair masked by zero looks like a match. That matters where a
//!   verdict is opened ([`experimental_tamper_evident_equal`] and
//!   [`experimental_tamper_evident_batched_join`]) and dealing is replaced by a joint
//!   protocol. The secret match bit uses no mask.
//! - **The dealer shuffles.** The MACs show that no value changed, not that the shuffle
//!   returned a permutation of its input.
//! - **It has not been externally reviewed (sq-qhy4).**
//!
//! So the registry still reports [`crate::backend::OperatorClass::EqualityJoin`] as it did
//! before, for the semi-honest path that the backend routes to, and these functions are named
//! `experimental_tamper_evident_*` rather than offered as the malicious tier.

use crate::authenticated::{auth_add_constant, auth_scale, auth_sub, AuthenticatedShare, MacKey};
use crate::coin_toss::CoinTossRandomness;
use crate::field::Fp;
use crate::join::{candidate_pairs, BatchedHiddenInput, HiddenValueJoin};
use crate::joint_mac::MacSource;
use crate::oblivious_join::{
    check_slot_limbs_cap, classify_tag, decode_opened_limbs, partial_result_from_slots, OutputSlot,
    PayloadRow, PayloadWidths, SlotPlan, MAX_SLOT_WORK,
};
use crate::partial::{MpcError, PartialResult};
use crate::shamir::{MacSession, ShamirBackend};
use oxrdf::Term;

/// Opened equalities fit this many operands in one check. The other loops check the
/// limit after each secret match bit or output multiplication and can overshoot by one step.
pub(crate) const MAX_PENDING_OPERANDS: usize = 1 << 14;

/// Each masked product leaves its difference and its mask waiting for the same check.
const PAIRS_PER_CHECK: usize = MAX_PENDING_OPERANDS / 2;

/// **Tamper-evident equality of two secret values.** Returns whether `a == b` and opens
/// nothing else about them; see the module docs for the model.
///
/// It opens `m = (a − b)·r` for a fresh nonzero mask `r`, after a check that covers `m` and
/// both of its factors. `m` is zero when the values are equal and uniform over the nonzero
/// field elements when they are not. The cleartext operands are arguments because one process
/// plays every party.
pub fn experimental_tamper_evident_equal(
    backend: &ShamirBackend,
    a: Fp,
    b: Fp,
) -> Result<bool, MpcError> {
    let mut dealer = backend.dealer();
    let mut session = dealer.new_mac_session();
    equal_in_session(&mut session, a, b)
}

pub(crate) fn equal_in_session<S: MacSource>(
    session: &mut MacSession<'_, S>,
    a: Fp,
    b: Fp,
) -> Result<bool, MpcError> {
    let a = session.share_inputs(None, &[a])?.remove(0);
    let b = session.share_inputs(None, &[b])?.remove(0);
    let verdicts = open_equalities(session, 1, |_, _| auth_sub(&a, &b))?;
    Ok(verdicts[0])
}

/// **The tamper-evident batched hidden-value join.** The same candidates, output schema,
/// bound rules and disclosure as [`HiddenValueJoin::batched_join`]: every party learns which
/// candidate pairs match, and never a key.
///
/// The payload of a pair that does not match is never shared.
pub fn experimental_tamper_evident_batched_join(
    backend: &ShamirBackend,
    left: &BatchedHiddenInput,
    right: &BatchedHiddenInput,
    bound: usize,
) -> Result<PartialResult, MpcError> {
    checked_join(backend, left, right, bound, MatchBits::Opened)
}

/// **The tamper-evident fully oblivious hidden-value join.** The same candidates, output
/// schema, bound rules and disclosure as
/// [`HiddenValueJoin::fully_oblivious_batched_join`]: no match bit is opened. The parties open
/// the shuffled output slots, and so learn the rows of the result and how many there are.
pub fn experimental_tamper_evident_fully_oblivious_batched_join(
    backend: &ShamirBackend,
    left: &BatchedHiddenInput,
    right: &BatchedHiddenInput,
    bound: usize,
) -> Result<PartialResult, MpcError> {
    checked_join(backend, left, right, bound, MatchBits::Secret)
}

/// Whether a join opens its match bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MatchBits {
    Opened,
    Secret,
}

/// All candidates use the same mode. Public verdicts need only one Boolean each.
enum Selectors {
    Public(Vec<bool>),
    Secret(Vec<AuthenticatedShare>),
}

fn checked_join(
    backend: &ShamirBackend,
    left: &BatchedHiddenInput,
    right: &BatchedHiddenInput,
    bound: usize,
    match_bits: MatchBits,
) -> Result<PartialResult, MpcError> {
    let mut dealer = backend.dealer();
    let mut session = dealer.new_mac_session();
    let slots = join_in_session(&mut session, backend, left, right, bound, match_bits)?;
    let mut out_vars = left.payload_vars.clone();
    out_vars.extend(right.payload_vars.iter().cloned());
    Ok(partial_result_from_slots(slots, out_vars))
}

/// The join on a session the caller owns, so that a test can deviate in it.
fn join_in_session(
    session: &mut MacSession,
    backend: &ShamirBackend,
    left: &BatchedHiddenInput,
    right: &BatchedHiddenInput,
    bound: usize,
    match_bits: MatchBits,
) -> Result<Vec<OutputSlot>, MpcError> {
    // Every refusal of the inputs comes before any of them is shared.
    let arity = left
        .payload_vars
        .len()
        .saturating_add(right.payload_vars.len());
    let join = HiddenValueJoin::new(backend.clone());
    join.preflight_output_shape(arity, bound)?;
    join.preflight_candidate_bound(left, right, bound)?;
    let pairs = candidate_pairs(&left.binding, &right.binding, left.len(), right.len())?;
    let rows: Vec<PayloadRow> = pairs
        .iter()
        .map(|&(i, j)| [left.rows[i].1.as_slice(), right.rows[j].1.as_slice()].concat())
        .collect();
    let rows: Vec<&[Option<Term>]> = rows.iter().map(Vec::as_slice).collect();
    let widths = PayloadWidths::derived(arity).resolve_rows(rows.iter().copied())?;
    let plan = SlotPlan::decide(rows, widths, bound, backend.parties(), backend.threshold())?;

    // One sharing per key, however many candidates it is in.
    let left_keys = share_keys(session, left)?;
    let right_keys = share_keys(session, right)?;
    let selectors = match_pairs(session, &pairs, &left_keys, &right_keys, match_bits)?;
    // A row is shared when its slot is built. A pair that is known not to match has none.
    let slots = SlotContents {
        dummy: &plan.dummy_block,
        limbs: &mut |session: &mut MacSession, i| {
            session.share_inputs(None, &plan.padded_slot_limbs(i)?)
        },
        decode: &|is_real, limbs| decode_opened_limbs(is_real, limbs, &plan.dummy_block, arity),
    };
    output_stage(session, slots, &selectors, bound)
}

/// The match decision for each of `pairs`.
fn match_pairs<S: MacSource>(
    session: &mut MacSession<'_, S>,
    pairs: &[(usize, usize)],
    left_keys: &[AuthenticatedShare],
    right_keys: &[AuthenticatedShare],
    match_bits: MatchBits,
) -> Result<Selectors, MpcError> {
    let difference = |k: usize| {
        let (i, j) = pairs[k];
        auth_sub(&left_keys[i], &right_keys[j])
    };
    match match_bits {
        MatchBits::Opened => {
            open_equalities(session, pairs.len(), |_, k| difference(k)).map(Selectors::Public)
        }
        MatchBits::Secret => {
            let key = session.mac_key();
            let mut bits = Vec::with_capacity(pairs.len());
            for k in 0..pairs.len() {
                bits.push(is_zero_bit(session, &difference(k)?, &key)?);
                session.mac_check_when_pending_exceeds(MAX_PENDING_OPERANDS)?;
            }
            Ok(Selectors::Secret(bits))
        }
    }
}

fn share_keys<S: MacSource>(
    session: &mut MacSession<'_, S>,
    input: &BatchedHiddenInput,
) -> Result<Vec<AuthenticatedShare>, MpcError> {
    let keys: Vec<Fp> = input.rows.iter().map(|(key, _)| *key).collect();
    session.share_inputs(None, &keys)
}

/// One check and one batch of opens per nonempty chunk.
pub(crate) fn checks_to_open_equalities(k: u64) -> u64 {
    k.div_ceil(PAIRS_PER_CHECK as u64)
}

/// Test differences in candidate order. Build only the current chunk, reuse its storage for
/// the masked products and keep only the public verdicts after each checked open.
pub(crate) fn open_equalities<S: MacSource>(
    session: &mut MacSession<'_, S>,
    count: usize,
    mut difference: impl FnMut(&mut MacSession<'_, S>, usize) -> Result<AuthenticatedShare, MpcError>,
) -> Result<Vec<bool>, MpcError> {
    let mut verdicts = Vec::with_capacity(count);
    for start in (0..count).step_by(PAIRS_PER_CHECK) {
        let end = count.min(start + PAIRS_PER_CHECK);
        let mut chunk = (start..end)
            .map(|i| difference(session, i))
            .collect::<Result<Vec<_>, _>>()?;
        let masks = session.authenticated_masks(chunk.len())?;
        if masks.len() != chunk.len() {
            return Err(MpcError::Protocol("expected one mask per equality".into()));
        }
        for (d, mask) in chunk.iter_mut().zip(masks) {
            *d = session.auth_mul(d, &mask)?;
        }
        let opened = session.mac_check_and_open(&chunk)?;
        verdicts.extend(opened.into_iter().map(|m| m == Fp::zero()));
    }
    Ok(verdicts)
}

/// `[[1{d = 0}]] = [[1 − d^(p−1)]]`, by the addition chain
/// `1, 2, 3, 6, 12, 15, 30, 60` on the number of trailing ones of the exponent:
/// `p − 1 = 2·(2^60 − 1)`.
fn is_zero_bit<S: MacSource>(
    session: &mut MacSession<'_, S>,
    d: &AuthenticatedShare,
    key: &MacKey,
) -> Result<AuthenticatedShare, MpcError> {
    // `ones_k` is `d^(2^k − 1)`, and `ones_(j+k) = ones_j^(2^k) · ones_k`.
    let ones_2 = append_ones(session, d, 1, d)?;
    let ones_3 = append_ones(session, &ones_2, 1, d)?;
    let ones_6 = append_ones(session, &ones_3, 3, &ones_3)?;
    let ones_12 = append_ones(session, &ones_6, 6, &ones_6)?;
    let ones_15 = append_ones(session, &ones_12, 3, &ones_3)?;
    let ones_30 = append_ones(session, &ones_15, 15, &ones_15)?;
    let ones_60 = append_ones(session, &ones_30, 30, &ones_30)?;
    let power = session.auth_mul(&ones_60, &ones_60)?;
    auth_add_constant(&auth_scale(&power, Fp::one().neg()), Fp::one(), key)
}

/// `high^(2^k) · low`.
fn append_ones<S: MacSource>(
    session: &mut MacSession<'_, S>,
    high: &AuthenticatedShare,
    k: usize,
    low: &AuthenticatedShare,
) -> Result<AuthenticatedShare, MpcError> {
    let mut power = high.clone();
    for _ in 0..k {
        power = session.auth_mul(&power, &power)?;
    }
    session.auth_mul(&power, low)
}

/// What the slots of a join hold.
struct SlotContents<'c, S: MacSource> {
    /// The public limbs of a slot without a row.
    dummy: &'c [Fp],
    /// Shares of the limbs of candidate `i`'s row, as many as `dummy` has.
    limbs: &'c mut RowLimbs<'c, S>,
    /// Reads the opened limbs of a slot. The flag says whether its tag is that of a row.
    decode: &'c DecodeLimbs<'c>,
}

type DecodeLimbs<'c> = dyn Fn(bool, &[Fp]) -> Result<PayloadRow, MpcError> + 'c;

type RowLimbs<'c, S> =
    dyn FnMut(&mut MacSession<'_, S>, usize) -> Result<Vec<AuthenticatedShare>, MpcError> + 'c;

/// Build the `bound` slots, shuffle them, and open them behind two checks: all tags, then the
/// limbs of all slots. A slot past the last selector is padding.
fn output_stage<S: MacSource>(
    session: &mut MacSession<'_, S>,
    contents: SlotContents<'_, S>,
    selectors: &Selectors,
    bound: usize,
) -> Result<Vec<OutputSlot>, MpcError> {
    let key = session.mac_key();
    let dummy = contents.dummy;
    let mut slots = Vec::with_capacity(bound);
    for i in 0..bound {
        let mut slot = Vec::with_capacity(1 + dummy.len());
        match selectors {
            Selectors::Public(bits) if bits.get(i) == Some(&true) => {
                slot.push(session.auth_const_sharing(Fp::one()));
                slot.extend((contents.limbs)(session, i)?);
            }
            Selectors::Secret(bits) if i < bits.len() => {
                let bit = &bits[i];
                slot.push(bit.clone());
                let limbs = (contents.limbs)(session, i)?;
                for (x, &pad) in limbs.iter().zip(dummy) {
                    // pad + bit·(x − pad)
                    let shifted = auth_add_constant(x, pad.neg(), &key)?;
                    let selected = session.auth_mul(bit, &shifted)?;
                    slot.push(auth_add_constant(&selected, pad, &key)?);
                    session.mac_check_when_pending_exceeds(MAX_PENDING_OPERANDS)?;
                }
            }
            // A public miss or a padding slot in either mode.
            _ => {
                slot.push(session.auth_const_sharing(Fp::zero()));
                slot.extend(dummy.iter().map(|&pad| session.auth_const_sharing(pad)));
            }
        }
        slots.push(slot);
    }

    let shuffled = session.shuffle_rows(slots)?;
    let (tags, limbs): (Vec<_>, Vec<_>) = shuffled
        .iter()
        .map(|slot| (slot[0].clone(), &slot[1..]))
        .unzip();
    let real = session
        .mac_check_and_open(&tags)?
        .into_iter()
        .map(classify_tag)
        .collect::<Result<Vec<bool>, _>>()?;
    // Every slot, the dummies too: see "The output stage" in the module docs.
    let opened = session.mac_check_and_open(&limbs.concat())?;

    let width = dummy.len();
    real.into_iter()
        .enumerate()
        .map(|(i, is_real)| {
            let row = (contents.decode)(is_real, &opened[i * width..(i + 1) * width])?;
            Ok(if is_real {
                OutputSlot::Row(row)
            } else {
                OutputSlot::Dummy
            })
        })
        .collect()
}

/// [`experimental_tamper_evident_equal`] without a trusted dealer: the parties of `source` make
/// the key, the mask and the re-sharings together, and the owner of each value shares it.
///
/// Two different values look equal with probability `1/p`, when the joint mask is zero. No
/// party can bring that about. See [`crate::joint_mac`] for the argument, the model and the
/// limits.
pub fn experimental_tamper_evident_equal_through(
    source: &mut CoinTossRandomness,
    a: Fp,
    b: Fp,
) -> Result<bool, MpcError> {
    equal_in_session(&mut source.new_mac_session()?, a, b)
}

/// [`experimental_tamper_evident_batched_join`] without a trusted dealer.
///
/// The result, the candidates and the bound rules are the same, and the parties learn which
/// candidate pairs match. Three things differ:
///
/// - Each holder shares the keys and payloads of all its rows that occur in a candidate before
///   any match is opened, so that it cannot choose a payload to fit the matches. The candidates
///   are public. The rows that match nothing are never opened.
/// - Each holder packs its own columns. The parties learn, for each holder, the packed width of
///   its longest row in a candidate, where the twin shows that of the longest joined row.
/// - Each pair looks like a match with probability `1/p` when it is none. See
///   [`crate::joint_mac`] for this, the model and the limits.
///
/// A holder that shares a payload which does not decode stops the run after the slots were
/// opened.
pub fn experimental_tamper_evident_batched_join_through(
    source: &mut CoinTossRandomness,
    left: &BatchedHiddenInput,
    right: &BatchedHiddenInput,
    bound: usize,
) -> Result<PartialResult, MpcError> {
    joint_join(source, left, right, bound, MatchBits::Opened)
}

/// [`experimental_tamper_evident_fully_oblivious_batched_join`] without a trusted dealer: no
/// match bit is opened. The differences are those of
/// [`experimental_tamper_evident_batched_join_through`], except the last: a match bit is exact.
pub fn experimental_tamper_evident_fully_oblivious_batched_join_through(
    source: &mut CoinTossRandomness,
    left: &BatchedHiddenInput,
    right: &BatchedHiddenInput,
    bound: usize,
) -> Result<PartialResult, MpcError> {
    joint_join(source, left, right, bound, MatchBits::Secret)
}

fn joint_join(
    source: &mut CoinTossRandomness,
    left: &BatchedHiddenInput,
    right: &BatchedHiddenInput,
    bound: usize,
    match_bits: MatchBits,
) -> Result<PartialResult, MpcError> {
    let plan = JointPlan::decide(source.party_set(), left, right, bound)?;
    let slots = joint_join_in_session(&mut source.new_mac_session()?, &plan, match_bits)?;
    let mut out_vars = left.payload_vars.clone();
    out_vars.extend(right.payload_vars.iter().cloned());
    Ok(partial_result_from_slots(slots, out_vars))
}

/// The public shape of a join in which each holder packs its own payload.
pub(crate) struct JointPlan<'p> {
    /// The candidates, as positions in [`SidePlan::rows`] of the two sides.
    pairs: Vec<(usize, usize)>,
    bound: usize,
    sides: [SidePlan<'p>; 2],
}

/// The rows that one holder shares, and how it packs them.
struct SidePlan<'p> {
    input: &'p BatchedHiddenInput,
    /// The rows that occur in a candidate, in increasing order. There are at most as many as
    /// candidates, and so at most `bound`.
    rows: Vec<usize>,
    /// The packing of `rows`.
    packing: SlotPlan<'p>,
}

impl<'p> JointPlan<'p> {
    /// Every refusal of the inputs comes from here, before any of them is shared.
    pub(crate) fn decide(
        (n, t): (usize, usize),
        left: &'p BatchedHiddenInput,
        right: &'p BatchedHiddenInput,
        bound: usize,
    ) -> Result<Self, MpcError> {
        let arity = left
            .payload_vars
            .len()
            .saturating_add(right.payload_vars.len());
        let join = HiddenValueJoin::new(ShamirBackend::new(n)?);
        join.preflight_output_shape(arity, bound)?;
        join.preflight_candidate_bound(left, right, bound)?;
        let pairs = candidate_pairs(&left.binding, &right.binding, left.len(), right.len())?;
        let side = |input: &'p BatchedHiddenInput,
                    mut rows: Vec<usize>|
         -> Result<SidePlan<'p>, MpcError> {
            rows.sort_unstable();
            rows.dedup();
            let cells: Vec<&[Option<Term>]> =
                rows.iter().map(|&i| input.rows[i].1.as_slice()).collect();
            let widths = PayloadWidths::derived(input.payload_vars.len())
                .resolve_rows(cells.iter().copied())?;
            let packing = SlotPlan::decide(cells, widths, bound, n, t)?;
            Ok(SidePlan {
                input,
                rows,
                packing,
            })
        };
        let sides = [
            side(left, pairs.iter().map(|&(i, _)| i).collect())?,
            side(right, pairs.iter().map(|&(_, j)| j).collect())?,
        ];
        let position = |side: usize, row: usize| {
            let rows: &[usize] = &sides[side].rows;
            rows.binary_search(&row).expect("the row is in a candidate")
        };
        let pairs = pairs
            .iter()
            .map(|&(i, j)| (position(0, i), position(1, j)))
            .collect();
        // Each side is within the limits; so must the slots be that hold both.
        let widths = sides.each_ref().map(|s| s.packing.limb_capacity());
        check_joint_work_budget(bound, widths, n, t)?;
        Ok(JointPlan {
            pairs,
            bound,
            sides,
        })
    }
}

/// Refuse a join without a dealer whose messages would hold more than [`MAX_SLOT_WORK`] field
/// elements. The count is an upper bound, from public sizes only.
///
/// A checked multiplication reduces two products. For each, `2t + 1` parties share a value.
/// Count private rows and the most rows that can be published. Salts, commitments and
/// verdicts are fixed per sharing and carry no field elements. The multiplications cover
/// input MACs, match bits, selection and `t + 1` shuffles in a row.
fn check_joint_work_budget(
    bound: usize,
    widths: [usize; 2],
    parties: usize,
    threshold: usize,
) -> Result<(), MpcError> {
    let width = widths.iter().sum();
    check_slot_limbs_cap(width)?;
    match joint_work(bound, width, parties, threshold) {
        Some(work) if work <= MAX_SLOT_WORK => Ok(()),
        other => Err(MpcError::Protocol(format!(
            "join without a dealer: B={bound} slots of 1 + {width} limbs between {parties} \
             parties take up to {} field elements in messages, more than the MAX_SLOT_WORK \
             budget of {MAX_SLOT_WORK}; refusing before anything is shared",
            other.map_or_else(|| "2^64 or more".to_string(), |work| work.to_string()),
        ))),
    }
}

/// Upper bound on the number of field elements in messages, or `None` on overflow.
fn joint_work(bound: usize, limbs: usize, parties: usize, threshold: usize) -> Option<u64> {
    /// More than [`is_zero_bit`] uses for one candidate.
    const PER_MATCH_BIT: u64 = 80;
    let (b, n, t) = (bound as u64, parties as u64, threshold as u64);
    let row = (limbs as u64).checked_add(1)?;
    // A Waksman network has at most this many switches.
    let switches = b.checked_mul(u64::from(b.max(1).next_power_of_two().ilog2()))?;
    let inputs = b.checked_mul(row)?.checked_mul(2)?;
    let selection = b.checked_mul(row)?;
    let matches = b.checked_mul(PER_MATCH_BIT)?;
    // Every switch moves a row, and its control bit is shared and checked.
    let shuffles = switches
        .checked_mul(t + 1)?
        .checked_mul(row.checked_add(2)?)?;
    inputs
        .checked_add(selection)?
        .checked_add(matches)?
        .checked_add(shuffles)?
        .checked_mul(2 * (2 * t + 1))?
        // Each value has t + 1 coefficients in each of n private and at most t public rows.
        .checked_mul((n + t) * (t + 1))
}

/// One holder's shared rows: a key and the packed payload for each row of [`SidePlan::rows`].
struct SharedSide {
    keys: Vec<AuthenticatedShare>,
    payload: Vec<AuthenticatedShare>,
}

/// The holder of one side shares the keys and the packed payload of its rows in candidates.
fn share_side<S: MacSource>(
    session: &mut MacSession<'_, S>,
    side: &SidePlan<'_>,
) -> Result<SharedSide, MpcError> {
    let mut limbs = Vec::new();
    for i in 0..side.rows.len() {
        limbs.extend(side.packing.padded_slot_limbs(i)?);
    }
    let keys: Vec<Fp> = side.rows.iter().map(|&i| side.input.rows[i].0).collect();
    Ok(SharedSide {
        keys: session.share_inputs(None, &keys)?,
        payload: session.share_inputs(None, &limbs)?,
    })
}

pub(crate) fn joint_join_in_session<S: MacSource>(
    session: &mut MacSession<'_, S>,
    plan: &JointPlan<'_>,
    match_bits: MatchBits,
) -> Result<Vec<OutputSlot>, MpcError> {
    let [left, right] = &plan.sides;
    // Everything the holders supply is shared before anything that depends on it is opened.
    let shared = [share_side(session, left)?, share_side(session, right)?];
    let selectors = match_pairs(
        session,
        &plan.pairs,
        &shared[0].keys,
        &shared[1].keys,
        match_bits,
    )?;
    let widths = [left.packing.limb_capacity(), right.packing.limb_capacity()];
    let dummy = [
        &left.packing.dummy_block[..],
        &right.packing.dummy_block[..],
    ]
    .concat();
    let contents = SlotContents {
        dummy: &dummy,
        limbs: &mut |_: &mut MacSession<'_, S>, slot: usize| {
            let (i, j) = plan.pairs[slot];
            let row = |side: usize, i: usize| {
                &shared[side].payload[i * widths[side]..(i + 1) * widths[side]]
            };
            Ok([row(0, i), row(1, j)].concat())
        },
        decode: &|is_real, limbs| {
            let mut row = Vec::new();
            for (side, limbs) in plan
                .sides
                .iter()
                .zip([&limbs[..widths[0]], &limbs[widths[0]..]])
            {
                let arity = side.input.payload_vars.len();
                row.extend(decode_opened_limbs(
                    is_real,
                    limbs,
                    &side.packing.dummy_block,
                    arity,
                )?);
            }
            Ok(row)
        },
    };
    output_stage(session, contents, &selectors, plan.bound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batched::RowBinding;
    use crate::field::P;
    use crate::joint_mac::{
        tests::{record, Event},
        Step,
    };
    use crate::oblivious_join::check_slot_work_budget;
    use crate::partial::HolderId;
    use crate::shamir::{Fault, OpenSite};
    use oxrdf::{Literal, Variable};

    const PARTIES: [usize; 3] = [3, 5, 7];
    const MODES: [MatchBits; 2] = [MatchBits::Opened, MatchBits::Secret];

    fn backend(n: usize) -> ShamirBackend {
        ShamirBackend::new_seeded(n, 0xA07_1010).unwrap()
    }

    /// One payload column. An empty string stands for an unbound cell.
    fn input(name: &str, rows: &[(u64, &str)], binding: RowBinding) -> BatchedHiddenInput {
        let rows = rows
            .iter()
            .map(|&(key, cell)| {
                let cell = (!cell.is_empty()).then(|| Literal::new_simple_literal(cell).into());
                (Fp::new(key), vec![cell])
            })
            .collect();
        BatchedHiddenInput::new(
            HolderId::new(name),
            vec![Variable::new_unchecked(name)],
            rows,
            binding,
        )
        .unwrap()
    }

    /// Full chunks need no extra check, and empty input needs none.
    #[test]
    fn the_number_of_checks_is_what_the_protocol_runs() {
        for (k, expected) in [(0, 0), (1, 1), (8192, 1), (8193, 2), (16385, 3)] {
            let backend = backend(3);
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            let d = session.authenticated_share(Fp::new(5));
            let verdicts = open_equalities(&mut session, k, |_, _| Ok(d.clone())).unwrap();
            assert_eq!(verdicts, vec![false; k]);
            let checks = session.values_checked_and_opened_for_test();
            assert_eq!(checks.len(), expected);
            assert_eq!(checks_to_open_equalities(k as u64), expected as u64);
            assert!(checks
                .iter()
                .all(|&(checked, opened)| checked == opened && (1..=8192).contains(&opened)));
            assert_eq!(checks.iter().map(|&(_, n)| n).sum::<usize>(), k);
        }
    }

    fn keyed(keys: &[&str]) -> RowBinding {
        RowBinding::Keyed(keys.iter().map(|k| k.to_string()).collect())
    }

    #[test]
    fn joint_keyed_joins_follow_both_sides_of_each_pair() {
        let l = ["left", "g", "skip", "g", "h", "g"];
        let r = ["right", "h", "gap", "g", "g", "g"];
        let left = input(
            "a",
            &[(1, "a"), (7, "b"), (2, "c"), (7, "d"), (9, "e"), (8, "f")],
            keyed(&l),
        );
        let right = input(
            "b",
            &[(3, "u"), (9, "v"), (4, "w"), (7, "x"), (8, "y"), (7, "z")],
            keyed(&r),
        );

        // Compare whole rows with multiplicity, regardless of the shuffle order.
        let mut expected = Vec::new();
        for (i, (x, a)) in left.rows.iter().enumerate() {
            for (j, (y, b)) in right.rows.iter().enumerate() {
                if l[i] == r[j] && x == y {
                    expected.push([a.as_slice(), b.as_slice()].concat());
                }
            }
        }
        assert_eq!(expected.len(), 6);
        expected.sort_by_cached_key(|row| format!("{row:?}"));
        let bound = 10;
        for n in [3, 4] {
            let plain = HiddenValueJoin::new(backend(n));
            let mut source = CoinTossRandomness::new_seeded(n, 17).unwrap();
            for mut result in [
                plain.batched_join(&left, &right, bound).unwrap().0,
                plain
                    .fully_oblivious_batched_join(&left, &right, bound)
                    .unwrap()
                    .0,
                experimental_tamper_evident_batched_join_through(&mut source, &left, &right, bound)
                    .unwrap(),
                experimental_tamper_evident_fully_oblivious_batched_join_through(
                    &mut source,
                    &left,
                    &right,
                    bound,
                )
                .unwrap(),
            ] {
                result.rows.sort_by_cached_key(|row| format!("{row:?}"));
                assert_eq!(result.rows, expected, "n={n}");
            }
        }
    }

    fn packed_width(term: &Option<Term>) -> usize {
        crate::oblivious_join::packed_term_limbs(term.as_ref().unwrap().to_string().len()).unwrap()
    }

    #[test]
    fn joint_joins_share_only_rows_in_candidates() {
        let long = "x".repeat(100_000);
        let side = |name: &str, cell, extra| {
            let mut rows = vec![(0, "unused"); extra];
            if name == "a" && extra > 0 {
                rows[0].1 = &long;
            }
            rows.push((7, cell));
            let mut labels = vec![name; extra];
            labels.push("pair");
            input(name, &rows, keyed(&labels))
        };
        for mode in MODES {
            for extra in [0, 128] {
                let left = side("a", "one", extra);
                let right = side("b", "a longer payload", extra);
                let expected = [left.rows[extra].1.clone(), right.rows[extra].1.clone()].concat();
                let mut source = CoinTossRandomness::new_seeded(3, 18).unwrap();
                let log = record(&mut source);
                let result = joint_join(&mut source, &left, &right, 1, mode).unwrap();
                let shared: usize = log
                    .borrow()
                    .iter()
                    .map(|event| match event {
                        Event::Sharing(Step::Input, None, values) => *values,
                        _ => 0,
                    })
                    .sum();
                assert_eq!(shared, 2 + expected.iter().map(packed_width).sum::<usize>());
                assert_eq!(result.rows, [expected]);
            }
        }
    }

    #[test]
    fn joint_work_bounds_the_sharing_messages() {
        use crate::joint_mac::Channel;
        use crate::vss::{exact::Recorder, Wire};
        use std::cell::RefCell;
        use std::rc::Rc;

        // Observe one receiver's actual coefficients, including batched mask draws
        // whose values never pass through Channel::sharing.
        #[derive(Default)]
        struct Observe(Rc<RefCell<Vec<Fp>>>);
        impl Channel for Observe {
            fn sharing(&mut self, _: Step, _: Option<u64>, _: &mut Vec<Fp>) -> Box<dyn Wire> {
                Box::new(Recorder {
                    corrupted: vec![1],
                    seen: self.0.clone(),
                })
            }
        }

        let wide = "x".repeat(420);
        let mut largest = 0.0_f64;
        for n in [3, 4, 5] {
            for mode in MODES {
                for bound in [1, 2, 3, 5] {
                    for cell in ["x", wide.as_str()] {
                        let left = input("a", &vec![(7, cell); bound], RowBinding::Positional);
                        let right = input("b", &vec![(7, "y"); bound], RowBinding::Positional);
                        let width =
                            packed_width(&left.rows[0].1[0]) + packed_width(&right.rows[0].1[0]);
                        let mut source = CoinTossRandomness::new_seeded(n, 19).unwrap();
                        let observer = Observe::default();
                        let coefficients = observer.0.clone();
                        source.channel = Box::new(observer);
                        let result = joint_join(&mut source, &left, &right, bound, mode).unwrap();
                        assert_eq!(result.rows.len(), bound);
                        let t = (n - 1) / 2;
                        // Every receiver gets the same length. Budget for t answers as well.
                        let actual = (coefficients.borrow().len() * (n + t)) as u64;
                        let work = joint_work(bound, width, n, t).unwrap();
                        assert!(
                            work >= actual,
                            "{mode:?} n={n} bound={bound} width={width}: {work} < {actual}"
                        );
                        if mode == MatchBits::Secret {
                            largest = largest.max(work as f64 / actual as f64);
                        }
                    }
                }
            }
        }
        assert!(largest <= 6.0, "largest ratio {largest}");
    }

    #[test]
    fn joint_work_is_refused_before_the_first_sharing() {
        let wide = "x".repeat(1200);
        let left = input("a", &[(7, &wide)], RowBinding::Positional);
        let right = input("b", &[(7, "y")], RowBinding::Positional);
        let width = packed_width(&left.rows[0].1[0]) + packed_width(&right.rows[0].1[0]);
        let bound = 1024;
        check_slot_work_budget(bound, width, 7, 3).unwrap();
        assert!(joint_work(bound, width, 7, 3).unwrap() > MAX_SLOT_WORK);
        for mode in MODES {
            let mut source = CoinTossRandomness::new_seeded(7, 20).unwrap();
            let log = record(&mut source);
            let result = joint_join(&mut source, &left, &right, bound, mode);
            assert!(log.borrow().is_empty());
            assert!(matches!(result, Err(MpcError::Protocol(m)) if m.contains("MAX_SLOT_WORK")));
        }
    }

    #[test]
    fn joint_limits_reject_combined_width_and_overflow() {
        use crate::oblivious_join::{MAX_OUTPUT_BOUND, MAX_SLOT_LIMBS};
        let half = MAX_SLOT_LIMBS / 2;
        check_slot_limbs_cap(half + 1).unwrap();
        let too_wide = check_joint_work_budget(1, [half, half + 1], 3, 1);
        assert!(matches!(too_wide, Err(MpcError::Protocol(m)) if m.contains("MAX_SLOT_LIMBS")));
        let overflow = check_joint_work_budget(MAX_OUTPUT_BOUND, [half, half], 64, 31);
        assert!(matches!(overflow, Err(MpcError::Protocol(m)) if m.contains("2^64 or more")));
    }

    /// Two candidates: the first matches, the second does not.
    fn one_match_one_miss() -> (BatchedHiddenInput, BatchedHiddenInput) {
        (
            input("a", &[(7, "x"), (8, "y")], RowBinding::Positional),
            input("b", &[(7, "u"), (9, "v")], RowBinding::Positional),
        )
    }

    /// Run a join on a session prepared by `prepare`; return its result and the session's
    /// counters: sharings dealt, multiplications, and values checked and opened per check.
    #[allow(clippy::type_complexity)]
    fn run(
        n: usize,
        (left, right): &(BatchedHiddenInput, BatchedHiddenInput),
        bound: usize,
        mode: MatchBits,
        prepare: impl Fn(&mut MacSession),
    ) -> (
        Result<Vec<OutputSlot>, MpcError>,
        usize,
        usize,
        Vec<(usize, usize)>,
    ) {
        let backend = backend(n);
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        prepare(&mut session);
        let slots = join_in_session(&mut session, &backend, left, right, bound, mode);
        let checks = session.values_checked_and_opened_for_test();
        (slots, session.shared, session.multiplied, checks)
    }

    /// A failed check, a refused open, or the shuffle's refusal of an inconsistent sharing. A
    /// decoding error is none of these: it would mean that a wrong value had been opened.
    fn is_abort<T>(result: &Result<T, MpcError>) -> bool {
        match result {
            Err(MpcError::MacCheckFailed { .. } | MpcError::Tampered { .. }) => true,
            Err(MpcError::Protocol(m)) => m.contains("is not a consistent degree-<= t sharing"),
            _ => false,
        }
    }

    #[test]
    fn equality_is_correct_at_every_party_count() {
        for n in PARTIES {
            let backend = backend(n);
            for a in [0, 1, 2, 1 << 60, P - 1] {
                for b in [0, 1, 2, 1 << 60, P - 1] {
                    let verdict =
                        experimental_tamper_evident_equal(&backend, Fp::new(a), Fp::new(b));
                    assert_eq!(verdict.unwrap(), a == b, "n={n} a={a} b={b}");
                }
            }
        }
    }

    #[test]
    fn the_secret_match_bit_is_one_only_for_zero() {
        let backend = backend(3);
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let key = session.mac_key();
        for d in [0, 1, 2, 3, 1 << 31, 0x0123_4567_89AB_CDEF, P - 2, P - 1] {
            let shared = session.authenticated_share(Fp::new(d));
            let bit = is_zero_bit(&mut session, &shared, &key).unwrap();
            let opened = session.mac_check_and_open(&[bit]).unwrap();
            assert_eq!(opened, vec![Fp::new((d == 0) as u64)], "d={d}");
        }
    }

    /// The checked joins return what the semi-honest ones return.
    #[test]
    fn both_joins_agree_with_their_semi_honest_twins() {
        let positional = (
            input(
                "a",
                &[(5, "p"), (6, "q"), (0, ""), (P - 1, "a longer literal")],
                RowBinding::Positional,
            ),
            input(
                "b",
                &[(5, ""), (7, "r"), (0, "s"), (P - 1, "t")],
                RowBinding::Positional,
            ),
        );
        // Group "g" fans out to 2 × 2 candidates; "h" and "i" have no partner.
        let keyed = (
            input(
                "a",
                &[(1, "p"), (2, "q"), (3, "r")],
                keyed(&["g", "g", "h"]),
            ),
            input(
                "b",
                &[(2, "s"), (1, "t"), (3, "u")],
                keyed(&["g", "g", "i"]),
            ),
        );
        let empty = (
            input("a", &[], RowBinding::Positional),
            input("b", &[], RowBinding::Positional),
        );
        for n in PARTIES {
            let backend = backend(n);
            let plain = HiddenValueJoin::new(backend.clone());
            for (case, matches, bounds) in [
                (&positional, 3, [4, 6]),
                (&keyed, 2, [4, 5]),
                (&empty, 0, [0, 2]),
            ] {
                let (left, right) = case;
                for bound in bounds {
                    let expected = plain.batched_join(left, right, bound).unwrap().0;
                    assert_eq!(expected.rows.len(), matches);
                    let opened =
                        experimental_tamper_evident_batched_join(&backend, left, right, bound)
                            .unwrap();
                    let secret = experimental_tamper_evident_fully_oblivious_batched_join(
                        &backend, left, right, bound,
                    )
                    .unwrap();
                    for checked in [opened, secret] {
                        assert_eq!(checked.vars, expected.vars);
                        assert_eq!(checked.rows, expected.rows, "n={n} bound={bound}");
                        assert_eq!(checked.holder, expected.holder);
                    }
                }
            }
        }
    }

    /// One deviation at every step of the real join, one step at a time: a wrong or
    /// inconsistent input, mask or payload sharing, and a wrong re-sharing in either
    /// reduction of any gate. Each one aborts, whether or not the candidate it touches
    /// matches.
    #[test]
    fn a_deviation_at_any_step_of_a_join_aborts() {
        let inputs = one_match_one_miss();
        let d = Fp::new(5);
        for n in PARTIES {
            for mode in MODES {
                let (honest, shared, multiplied, _) = run(n, &inputs, 3, mode, |_| {});
                let honest = honest.unwrap();
                assert_eq!(honest.len(), 3);
                assert_eq!(
                    honest.iter().filter(|s| **s != OutputSlot::Dummy).count(),
                    1
                );
                let shares = (0..shared)
                    .flat_map(|i| [Fault::ShiftShare(i, d), Fault::InconsistentShare(i)]);
                let products = (0..multiplied).flat_map(|i| {
                    [(d, Fp::zero()), (Fp::zero(), d), (d, d)]
                        .map(|(value, mac)| Fault::ShiftProduct(i, value, mac))
                });
                for fault in shares.chain(products) {
                    let (result, ..) = run(n, &inputs, 3, mode, |s| s.fault = Some(fault));
                    assert!(is_abort(&result), "n={n} {mode:?} {fault:?}: {result:?}");
                }
            }
        }
    }

    /// A zero mask would make any two keys look equal. Forcing it aborts instead.
    #[test]
    fn a_zeroed_mask_cannot_force_a_match() {
        const MASK: Fault = Fault::ZeroShare(2);
        for n in PARTIES {
            let backend = backend(n);
            let mut dealer = backend.dealer();

            // The product that the check withholds is the forged match.
            let mut session = dealer.new_mac_session();
            session.fault = Some(MASK);
            let a = session.authenticated_share(Fp::new(1));
            let b = session.authenticated_share(Fp::new(2));
            let r = session.authenticated_masks(1).unwrap().remove(0);
            let m = session.auth_mul(&auth_sub(&a, &b).unwrap(), &r).unwrap();
            assert_eq!(backend.reconstruct(m.value_shares()).unwrap(), Fp::zero());
            drop(session);

            let mut session = dealer.new_mac_session();
            session.fault = Some(MASK);
            let verdict = equal_in_session(&mut session, Fp::new(1), Fp::new(2));
            assert!(matches!(verdict, Err(MpcError::MacCheckFailed { .. })));
        }
    }

    /// A party that reports a wrong share at any open aborts the run, at `n = 2t + 1` too.
    #[test]
    fn a_wrong_share_at_an_open_aborts() {
        let inputs = one_match_one_miss();
        let wrong = |shares: &[crate::shamir::Share]| {
            let mut shares = shares.to_vec();
            shares[0].y = shares[0].y.add(Fp::one());
            shares
        };
        for n in PARTIES {
            for site in [
                OpenSite::MaskedCombination,
                OpenSite::MaskedSigma,
                OpenSite::Value,
            ] {
                let backend = backend(n);
                let mut dealer = backend.dealer();
                let mut session = dealer.new_mac_session();
                session.lie = Some((site, wrong));
                let verdict = equal_in_session(&mut session, Fp::new(1), Fp::new(2));
                assert!(is_abort(&verdict), "n={n} {site:?}");
                for mode in MODES {
                    let (result, ..) = run(n, &inputs, 3, mode, |s| s.lie = Some((site, wrong)));
                    assert!(is_abort(&result), "n={n} {mode:?} {site:?}");
                }
            }
        }
    }

    /// What each join opens. The fully oblivious one opens the slots and no match bit.
    #[test]
    fn only_the_documented_values_are_opened() {
        let inputs = one_match_one_miss();
        let bound = 4;
        let (_, _, _, opened) = run(3, &inputs, bound, MatchBits::Opened, |_| {});
        let (_, _, _, secret) = run(3, &inputs, bound, MatchBits::Secret, |_| {});
        let limbs = secret[1].0;
        assert!(limbs > 0 && limbs % bound == 0);
        assert_eq!(opened, [(2, 2), (bound, bound), (limbs, limbs)]);
        assert_eq!(secret, [(bound, bound), (limbs, limbs)]);
    }

    /// Every pair gets its own mask. Two pairs under one mask would open the ratio of their
    /// differences.
    #[test]
    fn every_pair_draws_its_own_mask() {
        let inputs = one_match_one_miss();
        let (_, shared, _, checks) = run(3, &inputs, 2, MatchBits::Opened, |_| {});
        let (keys, masks, limbs_of_one_row) = (4, 2, checks[2].0 / 2);
        // The rest is one mask per check.
        assert_eq!(shared, keys + masks + limbs_of_one_row + checks.len());
    }

    /// The slots come out in the shuffled order, not in the order of the candidates.
    #[test]
    fn the_output_slots_are_shuffled() {
        let names: Vec<String> = (0..16).map(|i| format!("r{i:02}")).collect();
        let rows: Vec<(u64, &str)> = names.iter().map(|r| (1, r.as_str())).collect();
        let inputs = (
            input("a", &rows, RowBinding::Positional),
            input("b", &rows, RowBinding::Positional),
        );
        for mode in MODES {
            let slots = run(3, &inputs, 16, mode, |_| {}).0.unwrap();
            let order: Vec<String> = slots
                .iter()
                .map(|slot| match slot {
                    OutputSlot::Row(row) => match &row[0] {
                        Some(Term::Literal(cell)) => cell.value().to_string(),
                        other => panic!("unexpected cell {other:?}"),
                    },
                    OutputSlot::Dummy => panic!("every pair matches"),
                })
                .collect();
            assert_ne!(order, names);
            let mut sorted = order;
            sorted.sort();
            assert_eq!(sorted, names);
        }
    }

    /// The number of recorded operands stays bounded, and the extra checks open nothing.
    #[test]
    fn a_long_join_checks_as_it_goes() {
        let rows: Vec<(u64, &str)> = (0..300).map(|i| (i, "x")).collect();
        let mut shifted = rows.clone();
        shifted[17].0 = 1_000;
        let inputs = (
            input("a", &rows, RowBinding::Positional),
            input("b", &shifted, RowBinding::Positional),
        );
        let (slots, _, _, checks) = run(3, &inputs, 300, MatchBits::Secret, |_| {});
        let real = slots.unwrap();
        assert_eq!(
            real.iter().filter(|s| **s != OutputSlot::Dummy).count(),
            299
        );
        assert!(checks.len() > 2);
        assert!(checks[..checks.len() - 2].iter().all(|c| *c == (0, 0)));
    }

    /// The last pair of a full chunk and both ends of the tail match. Each opening must
    /// cover just its own products, with no check of operands alone between chunks.
    #[test]
    fn opened_join_checks_and_opens_one_chunk_at_a_time() {
        const CHUNK: usize = 8192;
        let pairs = CHUNK + 3;
        let mut left = vec![(7, "x"); pairs];
        let mut right = vec![(8, "y"); pairs];
        for (i, a, b) in [
            (CHUNK - 1, "a", "p"),
            (CHUNK, "b", "q"),
            (CHUNK + 2, "c", "r"),
        ] {
            left[i] = (i as u64, a);
            right[i] = (i as u64, b);
        }
        let left = input("a", &left, RowBinding::Positional);
        let right = input("b", &right, RowBinding::Positional);
        let backend = backend(3);
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let slots = join_in_session(
            &mut session,
            &backend,
            &left,
            &right,
            pairs,
            MatchBits::Opened,
        )
        .unwrap();
        let expected = [("a", "p"), ("b", "q"), ("c", "r")].map(|(a, b)| {
            vec![
                Some(Literal::new_simple_literal(a).into()),
                Some(Literal::new_simple_literal(b).into()),
            ]
        });
        let vars = [left.payload_vars, right.payload_vars].concat();
        assert_eq!(partial_result_from_slots(slots, vars).rows, expected);
        let checks = session.values_checked_and_opened_for_test();
        // The last two opens are the slot tags and the packed payloads (three limbs each).
        assert_eq!(
            checks,
            [
                (CHUNK, CHUNK),
                (3, 3),
                (pairs, pairs),
                (3 * pairs, 3 * pairs)
            ]
        );
        assert_eq!(
            checks.len() as u64,
            checks_to_open_equalities(pairs as u64) + 2
        );
        assert_eq!(session.multiplied, pairs);
        assert_eq!(session.most_pending, MAX_PENDING_OPERANDS);
    }

    /// The secret match bits and the limbs of a wide slot also bound the waiting operands.
    #[test]
    fn the_operands_that_wait_for_a_check_are_bounded() {
        let backend = backend(3);
        let one_bit = {
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            let (key, x) = (session.mac_key(), session.authenticated_share(Fp::one()));
            is_zero_bit(&mut session, &x, &key).unwrap();
            session.most_pending
        };
        let most_pending = |inputs: &(BatchedHiddenInput, BatchedHiddenInput), mode| {
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            let bound = inputs.0.len();
            join_in_session(&mut session, &backend, &inputs.0, &inputs.1, bound, mode).unwrap();
            session.most_pending
        };

        let some: Vec<(u64, &str)> = (0..300).map(|i| (i, "")).collect();
        let side = |name| input(name, &some, RowBinding::Positional);
        let secret = most_pending(&(side("a"), side("b")), MatchBits::Secret);
        assert!(secret > MAX_PENDING_OPERANDS && secret <= MAX_PENDING_OPERANDS + one_bit);

        let wide = "x".repeat(100_000);
        let side = |name| input(name, &[(1, wide.as_str())], RowBinding::Positional);
        let limbs = most_pending(&(side("a"), side("b")), MatchBits::Secret);
        assert_eq!(limbs, MAX_PENDING_OPERANDS + 2);
    }

    /// The check that runs along the way waits for more than `limit` operands, and it is a
    /// full check: a wrong gate before it aborts there.
    #[test]
    fn mac_check_when_pending_exceeds_runs_a_full_check_past_the_limit() {
        let backend = backend(3);
        for fault in [None, Some(Fault::ShiftProduct(0, Fp::one(), Fp::zero()))] {
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            session.fault = fault;
            let x = session.authenticated_share(Fp::new(3));
            let y = session.authenticated_share(Fp::new(4));
            let product = session.auth_mul(&x, &y).unwrap();
            session.auth_mul(&product, &x).unwrap();
            // Two gates with two operands each are waiting.
            session.mac_check_when_pending_exceeds(4).unwrap();
            assert_eq!(session.sigma_opens_for_test(), 0);
            let checked = session.mac_check_when_pending_exceeds(3);
            assert_eq!(session.sigma_opens_for_test(), 1);
            assert_eq!(is_abort(&checked), fault.is_some());
        }
    }

    /// A refused join shares none of its inputs.
    #[test]
    fn refusals_come_before_the_first_input_is_shared() {
        let (left, right) = one_match_one_miss();
        let mixed = (left.clone(), input("b", &[(7, "u")], keyed(&["g"])));
        for mode in MODES {
            for (inputs, bound) in [(&(left.clone(), right.clone()), 1), (&mixed, 4)] {
                let (result, shared, ..) = run(3, inputs, bound, mode, |_| {});
                assert!(matches!(result, Err(MpcError::Protocol(_))));
                assert_eq!(shared, 0);
            }
        }
    }

    /// The shuffle refuses a row with an inconsistent sharing, and that ends the session. An
    /// aborted session does not shuffle either.
    #[test]
    fn a_refused_shuffle_ends_the_session_and_an_ended_session_does_not_shuffle() {
        let backend = backend(3);
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        session.fault = Some(Fault::InconsistentShare(1));
        let rows: Vec<Vec<AuthenticatedShare>> = (0..2)
            .map(|i| vec![session.authenticated_share(Fp::new(i))])
            .collect();
        let intact = vec![rows[0].clone()];
        assert!(is_abort(&session.shuffle_rows(rows)));
        for after in [
            session.shuffle_rows(intact.clone()).map(drop),
            session.mac_check_and_open(&intact[0]).map(drop),
        ] {
            assert!(
                matches!(&after, Err(MpcError::Protocol(m)) if m.contains("aborted on an earlier")),
                "{after:?}"
            );
        }
    }

    /// The shuffle moves each row as a whole, keeps values and MACs, and refreshes every
    /// sharing.
    #[test]
    fn the_shuffle_keeps_rows_and_refreshes_shares() {
        let backend = backend(5);
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let rows: Vec<Vec<AuthenticatedShare>> = (0..8)
            .map(|i| session.authenticated_share_batch(&[Fp::new(i), Fp::new(100 + i)]))
            .collect();
        let shuffled = session.shuffle_rows(rows.clone()).unwrap();
        let opened = session.mac_check_and_open(&shuffled.concat()).unwrap();
        let mut order: Vec<u64> = opened.chunks(2).map(|row| row[0].value()).collect();
        assert!(opened
            .chunks(2)
            .all(|row| row[1].value() == 100 + row[0].value()));
        assert_ne!(order, (0..8).collect::<Vec<_>>());
        order.sort_unstable();
        assert_eq!(order, (0..8).collect::<Vec<_>>());

        let shares = |rows: &[Vec<AuthenticatedShare>]| -> std::collections::BTreeSet<u64> {
            rows.concat()
                .iter()
                .flat_map(|x| x.value_shares().iter().chain(x.mac_shares()))
                .map(|share| share.y.value())
                .collect()
        };
        assert!(shares(&rows).is_disjoint(&shares(&shuffled)));
    }
}
