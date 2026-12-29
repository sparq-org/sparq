// sq-ka8m (sq-mnv5 residual; design Hole 4): TAMPER-EVIDENT secure
// greater-than over the decompose+compare chain. Every multiplication carries an
// IT-MAC (sq-km34.3, `MacSession::auth_mul`) and the boolean verdict is MAC-checked
// (sq-km34.4, `MacSession::mac_check`) BEFORE it is opened.
//! Honest-majority **tamper-evident-with-abort** secure greater-than — the IT-MAC
//! upgrade of the semi-honest [`crate::compare`] comparison chain (Hole 4).
//!
//! ## What this closes (design `research/mpc-malicious-security-design.md` Hole 4)
//!
//! The semi-honest [`crate::compare::secure_greater_than`] is a deep arithmetic
//! circuit — bit-decompose each operand, then an MSB-first chain of secret ANDs /
//! bit-equalities — and **every** product routes through
//! [`crate::shamir::mul_shares_raw`] + [`crate::shamir::ShamirDealer::degree_reduce`].
//! Each is a place a malicious party can inject an *undetected* offset: a forged
//! product share (Hole 1) or a wrong `degree_reduce` re-sharing (Hole 2), the latter
//! undetectable by Reed–Solomon even at over-provisioned `n` because the tampering is
//! on the value being re-shared, not on the open. The comparison is the **worst
//! case** of the four holes (design §1, Hole 4): a chain of Holes 1 + 2 with a final
//! boolean open at minimal `n = 2t+1` where RS redundancy is zero.
//!
//! ## The fix (design §2.4 route (a) + §2.5)
//!
//! Carry an information-theoretic MAC `m_x = α·x` (under a session-global,
//! secret-shared `[α]` no party knows) through the WHOLE chain:
//!
//! - operand bits are shared as **authenticated** values
//!   ([`crate::shamir::MacSession::authenticated_share`]);
//! - the `[0]`/`[1]` accumulators (`gt`, `eq`) are authenticated constants
//!   ([`crate::shamir::MacSession::auth_const_sharing`]);
//! - every secret AND / bit-equality is an authenticated multiplication
//!   ([`crate::shamir::MacSession::auth_mul`], the §2.4 mult-then-reduce that also
//!   MAC-covers the `degree_reduce` re-sharing);
//! - all linear ops (`1 − b`, `+`, scaling) carry the MAC for FREE
//!   ([`crate::authenticated`] `auth_*`).
//!
//! Then, **before the verdict is opened**, run ONE batched random-challenge MAC-check
//! ([`crate::shamir::MacSession::mac_check_and_open`], §2.5) over the verdict and both
//! operands of every multiplication in the chain, and **abort unless it passes**. A tamper
//! that leaves any of them inconsistent with its MAC cannot be fixed up without knowing
//! the secret `α`. This works at the minimal `n = 2t+1` — soundness comes from the secret
//! `α`, not from RS over-determination (design §2.5, the reason RS could not close Hole 1 /
//! Hole 4 but the MAC can).
//!
//! ## Security tier
//!
//! **Honest majority, active deviation by up to `t` compute parties, selective abort, in
//! the trusted-dealer model**, except with probability at most `3/p` (about `2^-59`) per
//! check. The statement and its assumptions are on
//! [`crate::shamir::MacSession::mac_check_and_open`].
//!
//! On the three-axis registry `ShamirBackend` still reports `OperatorClass::Comparison` as
//! [`crate::backend::SecurityDescriptor::semi_honest_only`]: AXIS-1 `SemiHonest`, AXIS-2
//! `Abort(Selective)`, AXIS-3 `HonestMajority` (refuses if `n ≤ 2t`). The class describes
//! the operator the backend routes to, which is the semi-honest [`crate::compare`]; and
//! this chain is not offered as AXIS-1 `Malicious` while a trusted
//! [`crate::shamir::ShamirDealer`] deals its inputs, key and check randomness and the
//! construction has no external review (sq-qhy4).
//!
//! A failed check is detected locally; nothing establishes that every honest party agrees
//! to abort, so it is not unanimous or identifiable abort, and not guaranteed output
//! delivery. It does NOT enter the dishonest-majority SPDZ regime (route (b) / sq-j5ok).
//! The exact integer operands are NEVER opened — only the 1-bit verdict, and only after
//! the MAC-check passes.

use crate::authenticated::{auth_add, auth_add_constant, auth_scale, auth_sub, AuthenticatedShare};
use crate::coin_toss::CoinTossRandomness;
use crate::compare::COMPARE_BITS;
use crate::field::Fp;
use crate::joint_mac::MacSource;
use crate::partial::MpcError;
use crate::shamir::{MacSession, ShamirBackend};

/// `n >= 2t+1` is required so each multiplication's degree reduction exists. Mirror
/// [`crate::compare`]'s fail-closed check, with the tamper-evident-mode message.
fn check_party_count(n: usize, t: usize) -> Result<(), MpcError> {
    if n < 2 * t + 1 {
        return Err(MpcError::Protocol(format!(
            "tamper-evident comparison needs n >= 2t+1 (each authenticated multiplication's \
             degree reduction does, and the MAC-check is honest-majority); got n = {n}, t = {t}"
        )));
    }
    Ok(())
}

/// Both operands must fit the [`COMPARE_BITS`] bit-decomposition so equality of the
/// recovered bits is equality of the field values (no wrap). Fail-closed.
///
/// **What the refusal discloses.** The same as the semi-honest twin
/// `compare::check_in_range`: that an operand was out of range and which one (by
/// `label`), never its value.
///
/// As in [`crate::compare`]'s twin, the operand is PRIVATE, so the range error
/// reports the bound only: the public bit-width / exclusive bound and `label` — the
/// operand POSITION, a fixed parameter name from the call site, never caller data.
fn check_in_range(label: &str, v: Fp) -> Result<(), MpcError> {
    if v.value() >= (1u64 << COMPARE_BITS) {
        return Err(MpcError::Protocol(format!(
            "tamper-evident comparison operand `{}` is out of range (must be < 2^{} = {}); the \
             bit-decomposition would wrap and the verdict would be wrong",
            label,
            COMPARE_BITS,
            1u64 << COMPARE_BITS
        )));
    }
    Ok(())
}

/// Share a cleartext value (held here ONLY because one process plays all parties —
/// exactly like [`crate::shamir::MacSession::authenticated_share`] / the dealer) into
/// [`COMPARE_BITS`] **authenticated** secret-shared bits, LSB-first. Each bit is a
/// fresh authenticated sharing of a 0/1 under the session key; the cleartext value is
/// used only to deal the bit shares and is never opened. Without a dealer the owner of `v`
/// shares the bits, and the caller has to check that they are bits.
fn share_auth_bits<S: MacSource>(
    session: &mut MacSession<'_, S>,
    v: Fp,
) -> Result<Vec<AuthenticatedShare>, MpcError> {
    let raw = v.value();
    let bits: Vec<Fp> = (0..COMPARE_BITS).map(|k| Fp::new((raw >> k) & 1)).collect();
    session.share_inputs(None, &bits)
}

/// `[a ∧ b]` for authenticated 0/1 sharings — one [`MacSession::auth_mul`] (the
/// §2.4 MAC-carrying multiplication). A multiplication on 0/1 values is logical AND.
fn auth_and<S: MacSource>(
    session: &mut MacSession<'_, S>,
    a: &AuthenticatedShare,
    b: &AuthenticatedShare,
) -> Result<AuthenticatedShare, MpcError> {
    session.auth_mul(a, b)
}

/// `[a ∧ ¬b]` for authenticated bits (= `a > b` at one bit). `¬b = 1 − b` is a FREE
/// local affine map on the authenticated sharing (value and MAC both updated); the
/// `∧` is one authenticated multiplication.
fn auth_and_not<S: MacSource>(
    session: &mut MacSession<'_, S>,
    a: &AuthenticatedShare,
    b: &AuthenticatedShare,
    key: &crate::authenticated::MacKey,
) -> Result<AuthenticatedShare, MpcError> {
    let not_b = auth_add_constant(&auth_scale(b, Fp::one().neg()), Fp::one(), key)?; // 1 - b
    auth_and(session, a, &not_b)
}

/// `[a == b]` for authenticated bits: `1 − (a − b)^2`. `(a−b)` is free (linear);
/// `(a−b)^2` is one authenticated multiplication; `1 − …` is free. Returns an
/// authenticated 0/1 (`1` iff the bits are equal).
fn auth_bit_eq<S: MacSource>(
    session: &mut MacSession<'_, S>,
    a: &AuthenticatedShare,
    b: &AuthenticatedShare,
    key: &crate::authenticated::MacKey,
) -> Result<AuthenticatedShare, MpcError> {
    let diff = auth_sub(a, b)?; // a - b ∈ {-1,0,1}
    let sq = session.auth_mul(&diff, &diff)?; // (a-b)^2 ∈ {0,1}
    auth_add_constant(&auth_scale(&sq, Fp::one().neg()), Fp::one(), key) // 1 - (a-b)^2
}

/// The MSB-first comparison recurrence over authenticated bit vectors (LSB-first
/// `a_bits`, `b_bits`), returning an authenticated sharing of the verdict bit `a > b`.
/// Identical recurrence to [`crate::compare`]'s `greater_than_bits`, but every
/// product is a [`MacSession::auth_mul`] and the accumulators are authenticated, so
/// the WHOLE chain stays MAC-carried.
fn auth_greater_than_bits<S: MacSource>(
    session: &mut MacSession<'_, S>,
    a_bits: &[AuthenticatedShare],
    b_bits: &[AuthenticatedShare],
    key: &crate::authenticated::MacKey,
) -> Result<AuthenticatedShare, MpcError> {
    let mut gt = session.auth_const_sharing(Fp::zero()); // [[0]]
    let mut eq = session.auth_const_sharing(Fp::one()); // [[1]]

    for k in (0..COMPARE_BITS).rev() {
        let a_k = &a_bits[k];
        let b_k = &b_bits[k];
        // term = eq · (a_k ∧ ¬b_k): contributes 1 only at the first MSB-down bit
        // where a_k=1, b_k=0 while everything above was equal.
        let a_gt_b_here = auth_and_not(session, a_k, b_k, key)?;
        let term = auth_and(session, &eq, &a_gt_b_here)?;
        gt = auth_add(&gt, &term)?;
        // eq = eq · (a_k == b_k): once a higher bit differed, eq is 0 forever.
        let eq_here = auth_bit_eq(session, a_k, b_k, key)?;
        eq = auth_and(session, &eq, &eq_here)?;
    }
    Ok(gt)
}

/// **Tamper-evident secure greater-than over two SECRET operands** (see the module
/// security tier for the model), opening only the verdict bit — and **only after a batched
/// IT-MAC check passes**.
///
/// Returns the boolean `a > b` (1 if `a > b`, else 0). The operands `a`, `b` are
/// passed as cleartext here ONLY because this routine plays ALL parties in one
/// process — it secret-shares their BITS as authenticated values internally and never
/// reconstructs them, exactly as the dealer that shares them does. The ONLY value ever
/// opened, besides the two masked opens of the MAC-check, is the 1-bit verdict.
///
/// ## Pipeline
///
/// 1. Bit-decompose both operands into [`COMPARE_BITS`] authenticated bits.
/// 2. Run the authenticated MSB-first comparator (`auth_greater_than_bits`) — every
///    gate a [`MacSession::auth_mul`].
/// 3. **MAC-check the verdict and every gate operand**, then open the verdict
///    ([`MacSession::mac_check_and_open`]). A deviation in any gate, in either operand
///    slot, aborts with [`MpcError::MacCheckFailed`] and opens nothing.
///
/// Both operands must be `< 2^`[`COMPARE_BITS`] (fail-closed). `n >= 2t+1`
/// (fail-closed).
pub fn experimental_tamper_evident_greater_than(
    backend: &ShamirBackend,
    a: Fp,
    b: Fp,
) -> Result<bool, MpcError> {
    check_party_count(backend.parties(), backend.threshold())?;
    check_in_range("a", a)?;
    check_in_range("b", b)?;

    let mut dealer = backend.dealer();
    let mut session = dealer.new_mac_session();
    greater_than_in_session(&mut session, a, b)
}

/// The protocol steps of [`experimental_tamper_evident_greater_than`], on a session the
/// caller owns so that a test can see which values it checks and opens. The caller has
/// already bounded the inputs.
pub(crate) fn greater_than_in_session<S: MacSource>(
    session: &mut MacSession<'_, S>,
    a: Fp,
    b: Fp,
) -> Result<bool, MpcError> {
    let key = session.mac_key();
    let a_bits = share_auth_bits(session, a)?;
    let b_bits = share_auth_bits(session, b)?;
    session.require_owned_bits(&[&a_bits[..], &b_bits[..]].concat())?;
    let verdict = auth_greater_than_bits(session, &a_bits, &b_bits, &key)?;

    // MAC-CHECK BEFORE OPEN (design §2.5): this verifies both operands of every gate above
    // as well as the verdict, then opens the verdict, and hands back the very bit the
    // check covered.
    let opened = session.mac_check_and_open(std::slice::from_ref(&verdict))?;
    verdict_bit(opened[0])
}

/// **Tamper-evident secure greater-than against a PUBLIC threshold** — the £100k
/// flatmate path. Returns `secret > threshold`, MAC-checked before open.
///
/// The threshold is public, so its bits are public CONSTANTS and the per-bit products
/// against it collapse to FREE local affine maps on the authenticated secret bits — no
/// authenticated multiplication is spent on the threshold side, only on the `eq`/`gt`
/// chain. Same security tier and pipeline as [`experimental_tamper_evident_greater_than`].
pub fn experimental_tamper_evident_threshold(
    backend: &ShamirBackend,
    secret: Fp,
    threshold: Fp,
) -> Result<bool, MpcError> {
    check_party_count(backend.parties(), backend.threshold())?;
    check_in_range("secret", secret)?;
    check_in_range("threshold", threshold)?;

    let mut dealer = backend.dealer();
    let mut session = dealer.new_mac_session();
    threshold_in_session(&mut session, secret, threshold)
}

/// The protocol steps of [`experimental_tamper_evident_threshold`]; see [`greater_than_in_session`].
pub(crate) fn threshold_in_session<S: MacSource>(
    session: &mut MacSession<'_, S>,
    secret: Fp,
    threshold: Fp,
) -> Result<bool, MpcError> {
    let key = session.mac_key();
    let a_bits = share_auth_bits(session, secret)?;
    session.require_owned_bits(&a_bits)?;
    let verdict = auth_greater_than_public_bits(session, &a_bits, threshold.value(), &key)?;
    let opened = session.mac_check_and_open(std::slice::from_ref(&verdict))?;
    verdict_bit(opened[0])
}

/// [`experimental_tamper_evident_greater_than`] without a trusted dealer: the parties of
/// `source` make the key, the masks and the re-sharings together, the owner of each operand
/// shares its bits, and the parties check that they are bits. See [`crate::joint_mac`] for what
/// that holds against, and for its limits.
pub fn experimental_tamper_evident_greater_than_through(
    source: &mut CoinTossRandomness,
    a: Fp,
    b: Fp,
) -> Result<bool, MpcError> {
    check_in_range("a", a)?;
    check_in_range("b", b)?;
    greater_than_in_session(&mut source.new_mac_session()?, a, b)
}

/// [`experimental_tamper_evident_threshold`] without a trusted dealer; see
/// [`experimental_tamper_evident_greater_than_through`].
pub fn experimental_tamper_evident_threshold_through(
    source: &mut CoinTossRandomness,
    secret: Fp,
    threshold: Fp,
) -> Result<bool, MpcError> {
    check_in_range("secret", secret)?;
    check_in_range("threshold", threshold)?;
    threshold_in_session(&mut source.new_mac_session()?, secret, threshold)
}

/// MSB-first comparison of authenticated secret bits `a_bits` against a PUBLIC value
/// `pub_val` (its bits are constants). Same recurrence as [`auth_greater_than_bits`]
/// but every product against a public bit is a FREE local affine map, so the only
/// authenticated multiplications are the `eq`/`gt` chain steps.
fn auth_greater_than_public_bits<S: MacSource>(
    session: &mut MacSession<'_, S>,
    a_bits: &[AuthenticatedShare],
    pub_val: u64,
    key: &crate::authenticated::MacKey,
) -> Result<AuthenticatedShare, MpcError> {
    let mut gt = session.auth_const_sharing(Fp::zero());
    let mut eq = session.auth_const_sharing(Fp::one());
    let l = a_bits.len();

    for k in (0..l).rev() {
        let a_k = &a_bits[k];
        let b_k = (pub_val >> k) & 1;
        // a_k == b_k with b_k PUBLIC: if b_k=1 it is a_k; if b_k=0 it is 1 - a_k.
        let eq_here = if b_k == 1 {
            // a_k ∧ ¬1 = 0 is a public constant ⇒ term = eq·0 = 0, gt unchanged
            // (skip the wasted auth_mul). (a_k == 1) == a_k.
            a_k.clone()
        } else {
            // b_k=0: a_k ∧ ¬0 = a_k ⇒ term = eq·a_k is a real authenticated mult.
            let term = auth_and(session, &eq, a_k)?;
            gt = auth_add(&gt, &term)?;
            // (a_k == 0) == 1 - a_k.
            auth_add_constant(&auth_scale(a_k, Fp::one().neg()), Fp::one(), key)?
        };
        eq = auth_and(session, &eq, &eq_here)?;
    }
    Ok(gt)
}

/// Open ONLY the verdict bit of an authenticated comparison result — the value
/// sharing `[verdict]` (the MAC is consumed by the check, never opened). The result is
/// a degree-`t` sharing of a 0/1. The open is strict
/// ([`crate::robust::reconstruct_strict`]): any share off the polynomial is refused, never
/// corrected. A non-boolean value is refused rather than coerced.
///
/// **This runs no MAC check.** Call it only on a verdict that
/// [`MacSession::mac_check`] has already passed in the same session. The entry points of
/// this module do not use it: they open through [`MacSession::mac_check_and_open`].
pub fn open_auth_verdict(
    backend: &ShamirBackend,
    verdict: &AuthenticatedShare,
) -> Result<bool, MpcError> {
    verdict_bit(crate::robust::reconstruct_strict(
        verdict.value_shares(),
        backend.threshold(),
    )?)
}

/// Coerce an ALREADY-OPENED verdict field element to a boolean, refusing anything that
/// is not `0` or `1` rather than silently rounding it. Split out of
/// [`open_auth_verdict`] so the MAC-checked paths can reuse it on the value handed back
/// by [`MacSession::mac_check_and_open`] — they must not re-open the sharing, or the
/// bit they act on would be bound to the checked bit only by convention.
pub(crate) fn verdict_bit(bit: Fp) -> Result<bool, MpcError> {
    if bit == Fp::zero() {
        Ok(false)
    } else if bit == Fp::one() {
        Ok(true)
    } else {
        Err(MpcError::Protocol(
            "tamper-evident comparison verdict reconstructed to a non-boolean field element \
             (expected 0 or 1) — refusing to coerce"
                .to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    //! sq-ka8m acceptance suite (design Hole 4 / §6 step 6). The load-bearing ones:
    //! - `differential_*`: across many (a,b)/(secret,threshold) pairs incl. edges,
    //!   the MAC-checked verdict equals the plaintext `a > b` / `secret > threshold`.
    //! - `tamper_in_*_is_caught`: a tampered gate / forged share / wrong re-sharing on
    //!   the authenticated chain makes the batched MAC-check ABORT
    //!   (`MpcError::MacCheckFailed`) — the witness that the upgrade is real.
    //! - `a_tampered_second_operand_cannot_flip_the_verdict`: the slot whose tamper the
    //!   gate's own MAC does not reveal (#4190).
    //! - `only_the_verdict_is_opened`: the operands are never reconstructed.
    use super::*;
    use crate::field::P;
    use crate::shamir::{ShamirBackend, Share};

    /// THE differential (both-secret): the MAC-checked verdict equals the plaintext
    /// `a > b` across a spread of values incl. edges, several honest-majority party
    /// counts. Deterministic seeds so the simulation reproduces.
    #[test]
    fn differential_tamper_evident_greater_than() {
        let cases: &[(u64, u64)] = &[
            (0, 0),
            (1, 0),
            (0, 1),
            (5, 5),
            (100_000, 100_000),
            (100_001, 100_000),
            (99_999, 100_000),
            (1 << 59, (1 << 59) - 1),
            ((1 << 60) - 1, 0),
            ((1 << 60) - 1, (1 << 60) - 2),
            (42, 1_000_000),
            (1_000_000, 42),
        ];
        for n in [3usize, 5, 7] {
            for (idx, &(a, b)) in cases.iter().enumerate() {
                let backend = ShamirBackend::new_seeded(
                    n,
                    (idx as u64).wrapping_mul(131).wrapping_add(n as u64),
                )
                .unwrap();
                let got =
                    experimental_tamper_evident_greater_than(&backend, Fp::new(a), Fp::new(b))
                        .unwrap();
                assert_eq!(
                    got,
                    a > b,
                    "n={n}: tamper-evident verdict for ({a} > {b}) must match plaintext"
                );
            }
        }
    }

    /// THE differential against a public threshold (the four-flatmates £100k path).
    #[test]
    fn differential_tamper_evident_threshold() {
        let cases: &[(u64, u64)] = &[
            (0, 0),
            (100_001, 100_000),
            (100_000, 100_000),
            (99_999, 100_000),
            (1_000_000, 999_999),
            (1, 1_000_000),
        ];
        for n in [3usize, 5, 7] {
            for (idx, &(s, thr)) in cases.iter().enumerate() {
                let backend =
                    ShamirBackend::new_seeded(n, (idx as u64).wrapping_mul(71).wrapping_add(9))
                        .unwrap();
                let got = experimental_tamper_evident_threshold(&backend, Fp::new(s), Fp::new(thr))
                    .unwrap();
                assert_eq!(
                    got,
                    s > thr,
                    "n={n}: tamper-evident threshold verdict ({s} > {thr}) must match plaintext"
                );
            }
        }
    }

    /// ACCEPTANCE (the witness, end-to-end): a tampered operand bit that flows into
    /// the verdict makes the full [`experimental_tamper_evident_greater_than`] pipeline ABORT
    /// fail-closed — it never returns a wrong boolean. We pick `a = 1, b = 0` so the
    /// verdict is decided at bit 0 with `eq = 1` (the bit is not masked by a zeroed
    /// `eq`), and corrupt bit 0 of `a` into a consistent sharing of a DIFFERENT value
    /// without fixing its MAC (the canonical Hole-2 deviation).
    ///
    /// The bit is an operand of the chain's first gates, so the MAC-check itself rejects
    /// it. The non-boolean guard in [`verdict_bit`] is a second line, not what fires here.
    #[test]
    fn tamper_in_an_operand_bit_aborts_fail_closed() {
        // Drive the chain manually so we can corrupt bit 0 of `a` mid-pipeline, then
        // run BOTH guards (MAC-check, then open) exactly as the public entry point does.
        let backend = ShamirBackend::new_seeded(5, 0xCA8E).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let key = session.mac_key();

        let mut a_bits = share_auth_bits(&mut session, Fp::new(1)).unwrap();
        let b_bits = share_auth_bits(&mut session, Fp::new(0)).unwrap();
        a_bits[0] = tamper_value(&a_bits[0]); // value+δ, MAC untouched

        let verdict = auth_greater_than_bits(&mut session, &a_bits, &b_bits, &key).unwrap();
        let outcome = session.mac_check_and_open(std::slice::from_ref(&verdict));
        assert!(
            matches!(outcome, Err(MpcError::MacCheckFailed { .. })),
            "a tampered deciding operand bit must abort at the MAC check, got {outcome:?}"
        );
    }

    /// Each production entry point runs one MAC check, and it covers the gate operands as
    /// well as the verdict.
    #[test]
    fn the_entry_points_mac_check_before_they_open() {
        let backend = ShamirBackend::new_seeded(3, 0x4153).unwrap();
        type Entry = fn(&mut MacSession, Fp, Fp) -> Result<bool, MpcError>;
        for entry in [greater_than_in_session as Entry, threshold_in_session] {
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            assert!(entry(&mut session, Fp::new(6), Fp::new(5)).unwrap());
            assert_eq!(session.values_checked_and_opened_for_test(), [(1, 1)]);
            assert!(session.last_check_for_test().chis.len() > COMPARE_BITS);
        }
    }

    /// Parties 1 and 2 of 5 shift their shares by the multiple of `(x − 4)(x − 5)` that
    /// makes an error-correcting open read a `0` as a `1`.
    #[test]
    fn opening_a_checked_verdict_never_corrects_shares() {
        let backend = ShamirBackend::new_seeded(5, 0x0BE4).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let verdict = session.authenticated_share(Fp::zero());
        session.mac_check(std::slice::from_ref(&verdict)).unwrap();
        assert!(!open_auth_verdict(&backend, &verdict).unwrap());

        let c = Fp::new(20).inv();
        let mut lying = verdict.value_shares().to_vec();
        lying[0].y = lying[0].y.add(c.mul(Fp::new(12)));
        lying[1].y = lying[1].y.add(c.mul(Fp::new(6)));
        assert_eq!(backend.reconstruct(&lying).unwrap(), Fp::one());
        let lying = AuthenticatedShare::new(lying, verdict.mac_shares().to_vec()).unwrap();
        assert!(matches!(
            open_auth_verdict(&backend, &lying),
            Err(MpcError::Tampered { .. })
        ));
    }

    /// ACCEPTANCE (#4190): bit 0 of `b` is lowered from `1` to `0`, so `1 > 1` becomes
    /// `1 > 0`. Every value downstream stays boolean, and `¬b` enters its gate in the
    /// SECOND `auth_mul` slot, whose tamper the output's own MAC adopts. The verdict's MAC
    /// is therefore consistent with the wrong answer; the check on the operands is what
    /// aborts.
    #[test]
    fn a_tampered_second_operand_cannot_flip_the_verdict() {
        let backend = ShamirBackend::new_seeded(5, 0x4190).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let key = session.mac_key();
        let a = session.authenticated_share(Fp::one());
        let b = session.authenticated_share(Fp::one());
        let lowered: Vec<Share> = b
            .value_shares()
            .iter()
            .map(|s| Share {
                x: s.x,
                y: s.y.sub(Fp::one()),
            })
            .collect();
        let b = AuthenticatedShare::new(lowered, b.mac_shares().to_vec()).unwrap();

        // The comparator's gate at the deciding bit: a ∧ ¬b.
        let a_gt_b = auth_and_not(&mut session, &a, &b, &key).unwrap();
        let flipped = backend.reconstruct(a_gt_b.value_shares()).unwrap();
        assert_eq!(flipped, Fp::one(), "the tamper flips 1 > 1 to true");
        assert_eq!(
            backend.reconstruct(a_gt_b.mac_shares()).unwrap(),
            session.alpha_for_test().mul(flipped),
            "and the output's own MAC agrees with the wrong value"
        );
        let checked = session.mac_check_and_open(std::slice::from_ref(&a_gt_b));
        assert!(
            matches!(checked, Err(MpcError::MacCheckFailed { .. })),
            "a tampered second operand must abort, got {checked:?}"
        );

        // The same deviation inside the full comparator.
        drop(session);
        let mut session = dealer.new_mac_session();
        let key = session.mac_key();
        let a_bits = share_auth_bits(&mut session, Fp::one()).unwrap();
        let mut b_bits = share_auth_bits(&mut session, Fp::one()).unwrap();
        b_bits[0] = {
            let lowered = b_bits[0]
                .value_shares()
                .iter()
                .map(|s| Share {
                    x: s.x,
                    y: s.y.sub(Fp::one()),
                })
                .collect();
            AuthenticatedShare::new(lowered, b_bits[0].mac_shares().to_vec()).unwrap()
        };
        let verdict = auth_greater_than_bits(&mut session, &a_bits, &b_bits, &key).unwrap();
        assert!(
            open_auth_verdict(&backend, &verdict).unwrap(),
            "unchecked, the comparator would report 1 > 1"
        );
        let checked = session.mac_check_and_open(std::slice::from_ref(&verdict));
        assert!(
            matches!(checked, Err(MpcError::MacCheckFailed { .. })),
            "the comparator must abort, got {checked:?}"
        );
    }

    /// ACCEPTANCE: a tamper INTRODUCED at the verdict (post-chain) — a wrong re-sharing
    /// of the final product would land here — is caught by the MAC-check.
    #[test]
    fn tamper_in_the_verdict_is_caught() {
        let backend = ShamirBackend::new_seeded(5, 0x5151).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let key = session.mac_key();
        let a_bits = share_auth_bits(&mut session, Fp::new(9)).unwrap();
        let b_bits = share_auth_bits(&mut session, Fp::new(4)).unwrap();
        let verdict = auth_greater_than_bits(&mut session, &a_bits, &b_bits, &key).unwrap();

        // Corrupt the verdict's value sharing without fixing its MAC.
        let tampered = tamper_value(&verdict);
        let checked = session.mac_check(std::slice::from_ref(&tampered));
        assert!(
            matches!(checked, Err(MpcError::MacCheckFailed { .. })),
            "a tampered verdict must make the MAC-check abort, got {checked:?}"
        );
    }

    /// ACCEPTANCE: a tamper on the MAC sharing (not the value) is ALSO caught — the
    /// check binds value and MAC, so changing either side breaks σ == 0.
    #[test]
    fn tamper_in_the_mac_is_caught() {
        let backend = ShamirBackend::new_seeded(5, 0x3C3C).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let key = session.mac_key();
        let a_bits = share_auth_bits(&mut session, Fp::new(6)).unwrap();
        let b_bits = share_auth_bits(&mut session, Fp::new(6)).unwrap();
        let verdict = auth_greater_than_bits(&mut session, &a_bits, &b_bits, &key).unwrap();
        let tampered = tamper_mac(&verdict);
        let checked = session.mac_check(std::slice::from_ref(&tampered));
        assert!(
            matches!(checked, Err(MpcError::MacCheckFailed { .. })),
            "a tampered MAC must make the MAC-check abort, got {checked:?}"
        );
    }

    /// ACCEPTANCE: the HONEST path's MAC-check PASSES (no false abort) for every
    /// verdict — the dual of the tamper tests. If the chain were not consistently
    /// MAC-carried, this would spuriously abort.
    #[test]
    fn honest_path_mac_check_passes() {
        for n in [3usize, 5, 7] {
            for &(a, b) in &[(7u64, 3u64), (3, 7), (5, 5), (0, 1), (1_000_000, 0)] {
                let backend =
                    ShamirBackend::new_seeded(n, a.wrapping_add(b).wrapping_add(1)).unwrap();
                let mut dealer = backend.dealer();
                let mut session = dealer.new_mac_session();
                let key = session.mac_key();
                let a_bits = share_auth_bits(&mut session, Fp::new(a)).unwrap();
                let b_bits = share_auth_bits(&mut session, Fp::new(b)).unwrap();
                let verdict = auth_greater_than_bits(&mut session, &a_bits, &b_bits, &key).unwrap();
                session
                    .mac_check(std::slice::from_ref(&verdict))
                    .expect("honest path must pass the MAC-check");
                // And the verdict opens to the right boolean.
                assert_eq!(open_auth_verdict(&backend, &verdict).unwrap(), a > b);
            }
        }
    }

    /// ACCEPTANCE: `auth_mul` is correct AND tamper-evident — `a·b·c` chains and a
    /// wrong re-sharing of an intermediate product is caught (design §6 step 3
    /// acceptance). This test tampers the OUTPUT value sharing of an authenticated
    /// product (`[z]` inconsistent with its MAC), the same OBSERVABLE deviation a
    /// wrong re-sharing produces, so the check catches it. It does NOT distinguish a
    /// SOUND MAC-carry from the (rejected) UNSOUND one, because a post-hoc value
    /// tamper happens after the MAC is committed either way — that discrimination is
    /// the dedicated job of [`mac_carry_soundness_distinguished_by_in_reduce_tamper`]
    /// (sq-81gd), which injects the deviation INSIDE the value degree-reduce.
    #[test]
    fn auth_mul_chain_is_correct_and_tamper_evident() {
        let backend = ShamirBackend::new_seeded(7, 0xABBA).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();

        // a·b·c with a,b,c = 3,5,7 → 105.
        let a = session.authenticated_share(Fp::new(3));
        let b = session.authenticated_share(Fp::new(5));
        let c = session.authenticated_share(Fp::new(7));
        let ab = session.auth_mul(&a, &b).unwrap();
        let abc = session.auth_mul(&ab, &c).unwrap();
        // Honest: opens to 105 and passes the check.
        session.mac_check(std::slice::from_ref(&abc)).unwrap();
        assert_eq!(
            backend.reconstruct(abc.value_shares()).unwrap(),
            Fp::new(105)
        );

        // Tampered: corrupt the product value → caught.
        let tampered = tamper_value(&abc);
        assert!(matches!(
            session.mac_check(std::slice::from_ref(&tampered)),
            Err(MpcError::MacCheckFailed { .. })
        ));
    }

    /// sq-81gd — **THE regression test that distinguishes the SOUND
    /// MAC-carry from the UNSOUND one by tampering INSIDE the value `degree_reduce`.**
    ///
    /// The other tamper tests in this module (and `auth_mul_chain_is_correct_and_
    /// tamper_evident`) corrupt the OUTPUT value sharing of a completed `auth_mul`.
    /// That models the *observable* result of a wrong re-sharing, but it CANNOT
    /// discriminate the production MAC-carry (`[α·z] = reduce([α·x]·[y])`, an
    /// independent reduce) from the design's REJECTED alternative
    /// (`[α·z] = reduce([z]·[α])`): a post-hoc value tamper lands AFTER the MAC is
    /// committed, so BOTH carries would catch it. The genuine "Hole 2" attack — a
    /// deviating party re-sharing `h_i + δ` INSIDE the BGW reduce — produces a
    /// *perfectly consistent* degree-`t` `[z]` of a WRONG product, with nothing for
    /// Reed–Solomon to detect, and ONLY the independence of the two reduces makes the
    /// MAC catch it. This test injects exactly that, then runs it through BOTH carries
    /// and asserts they DIVERGE:
    ///
    /// - **SOUND** (`MacCarry::SoundIndependentReduce`): the MAC reduce never saw `δ`,
    ///   so `[α·z]` holds the true `α·z` while `[z]` opens to `z + λδ` →
    ///   `σ = α·z − (z+λδ)·α = −λδ·α ≠ 0` → `mac_check` ABORTS. Tamper CAUGHT.
    /// - **UNSOUND** (`MacCarry::UnsoundFromValueTimesAlpha`): `[α·z]` is recomputed
    ///   as `reduce([z]·[α])` from the tampered `[z]`, so it tracks `α·(z+λδ)` and
    ///   `σ = 0` → `mac_check` PASSES on a WRONG product. Tamper MISSED.
    ///
    /// The divergence is the whole point: it proves the soundness lives in the
    /// independent MAC reduce, not in any post-hoc consistency / RS check. If a future
    /// refactor "simplified" `auth_mul` to recompute the MAC from the reduced value,
    /// the SOUND assertion here would start failing — this is the guard that catches
    /// that regression. We also sanity-check that the honest run (no `δ`) passes under
    /// the production `auth_mul`, and that the in-reduce tamper alone (no MAC) leaves
    /// `[z]` a *consistent* sharing the robust open does NOT flag (so the catch really
    /// is the MAC, not RS).
    #[test]
    fn mac_carry_soundness_distinguished_by_in_reduce_tamper() {
        use crate::shamir::MacCarry;
        // n = 5, t = 2 → 2t+1 = 5: the MINIMAL honest-majority count, where the
        // degree-2t product has ZERO RS redundancy — so RS/robust opens cannot help
        // and the MAC is the SOLE detector (the regime the MAC was added for).
        let backend = ShamirBackend::new_seeded(5, 0x81_9D).unwrap();
        let t = backend.threshold();
        assert_eq!(t, 2);
        assert_eq!(
            backend.parties(),
            2 * t + 1,
            "minimal honest-majority count"
        );

        let x_val = Fp::new(6);
        let y_val = Fp::new(7);
        let true_z = x_val.mul(y_val); // 42
        let delta = Fp::new(123);
        // Re-sharing party 0 deviates; the reduced secret shifts by λ_0·δ ≠ 0
        // (λ_0 is the nonzero Lagrange-at-0 weight for the first recombination point).
        let reshare_party = 0usize;

        // ---- (a) honest production auth_mul passes and is correct (no behaviour
        //          change on the clean path). ----
        {
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            let x = session.authenticated_share(x_val);
            let y = session.authenticated_share(y_val);
            let z = session.auth_mul(&x, &y).unwrap();
            session.mac_check(std::slice::from_ref(&z)).unwrap();
            assert_eq!(backend.reconstruct(z.value_shares()).unwrap(), true_z);
        }

        // ---- (b) SOUND carry, tamper INSIDE the value reduce → MAC-check ABORTS,
        //          and the tampered value is a CONSISTENT (undetectable-by-RS)
        //          sharing of the wrong product. ----
        {
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            let x = session.authenticated_share(x_val);
            let y = session.authenticated_share(y_val);
            let z = session
                .auth_mul_with_value_reduce_tamper_for_test(
                    &x,
                    &y,
                    reshare_party,
                    delta,
                    MacCarry::SoundIndependentReduce,
                )
                .unwrap();

            // The value sharing is internally CONSISTENT: the robust degree-t open
            // succeeds (no RS flag) and yields the WRONG product — exactly the Hole-2
            // codeword. (If this were an off-curve tamper the open would error.)
            let opened = backend.reconstruct(z.value_shares()).unwrap();
            assert_ne!(
                opened, true_z,
                "in-reduce δ must shift the reduced product to a wrong value"
            );

            // The SOUND MAC reduce never saw δ → σ ≠ 0 → ABORT. THIS is the catch
            // that a post-hoc value tamper test cannot uniquely attribute to the MAC.
            assert!(
                matches!(
                    session.mac_check(std::slice::from_ref(&z)),
                    Err(MpcError::MacCheckFailed { .. })
                ),
                "SOUND independent MAC reduce must catch an in-reduce value tamper"
            );
        }

        // ---- (c) UNSOUND carry, SAME tamper → MAC-check PASSES (false negative).
        //          This is the discriminator: the unsound MAC tracks the tampered
        //          value, so σ = 0 and a WRONG product would be silently accepted. ----
        {
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            let x = session.authenticated_share(x_val);
            let y = session.authenticated_share(y_val);
            let z = session
                .auth_mul_with_value_reduce_tamper_for_test(
                    &x,
                    &y,
                    reshare_party,
                    delta,
                    MacCarry::UnsoundFromValueTimesAlpha,
                )
                .unwrap();

            let opened = backend.reconstruct(z.value_shares()).unwrap();
            assert_ne!(opened, true_z, "same in-reduce tamper → same wrong value");

            // The UNSOUND recompute `[α·z] = reduce([z]·[α])` makes the MAC track the
            // tampered z, so the batched check is FOOLED — it passes on a wrong result.
            // This is the false negative the sound design avoids; the two carries
            // DIVERGING on the identical in-reduce tamper is the property sq-81gd pins.
            assert!(
                session.mac_check(std::slice::from_ref(&z)).is_ok(),
                "UNSOUND [z]·[α] MAC carry is FOOLED by the in-reduce tamper (σ = 0) — \
                 this divergence from the sound route is what the test must exhibit"
            );
        }
    }

    /// **The COORDINATED Hole-2 deviation — a deviating party re-shares
    /// wrongly in BOTH degree-reduces of the same `auth_mul`, and is still caught.**
    ///
    /// [`mac_carry_soundness_distinguished_by_in_reduce_tamper`] deviates only in the
    /// VALUE reduce, so by itself it does not exercise the other two cases the design's
    /// adversary model admits (§2.4: up to `t` corruptions, deviating in both rounds,
    /// choosing the deviations jointly). This test walks all three:
    ///
    /// - `(δ_v ≠ 0, δ_m = 0)` — value reduce only → `σ = −α·δ_v ≠ 0`;
    /// - `(δ_v = 0, δ_m ≠ 0)` — MAC reduce only → `σ = δ_m ≠ 0`;
    /// - `(δ_v ≠ 0, δ_m ≠ 0)` — BOTH, coordinated → `σ = δ_m − α·δ_v`, which the
    ///   adversary can only zero by picking `δ_m = α·δ_v`, i.e. by guessing the secret
    ///   `α` its `≤ t` shares are independent of (probability `1/p ≈ 2^-61`).
    ///
    /// Every case must `MacCheckFailed`-abort. This is what makes the design record's
    /// "MAC-covered in both rounds, including under coordinated deviation" claim
    /// non-vacuous rather than an assertion about the single-round case only.
    #[test]
    fn coordinated_tamper_in_both_reduces_is_caught() {
        // n = 5, t = 2 → the minimal honest-majority count, where the degree-2t product
        // has ZERO RS redundancy and the MAC is the sole detector.
        let backend = ShamirBackend::new_seeded(5, 0xC0_0D).unwrap();
        assert_eq!(backend.parties(), 2 * backend.threshold() + 1);

        let x_val = Fp::new(6);
        let y_val = Fp::new(7);
        let reshare_party = 0usize;

        // (δ_v, δ_m): value-only, MAC-only, and both-coordinated.
        for (value_delta, mac_delta) in [
            (Fp::new(123), Fp::zero()),
            (Fp::zero(), Fp::new(456)),
            (Fp::new(123), Fp::new(456)),
        ] {
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            let x = session.authenticated_share(x_val);
            let y = session.authenticated_share(y_val);
            let z = session
                .auth_mul_with_both_reduces_tampered_for_test(
                    &x,
                    &y,
                    reshare_party,
                    value_delta,
                    mac_delta,
                )
                .unwrap();

            // Both sharings stay internally CONSISTENT degree-t codewords — the robust
            // open succeeds and RS flags nothing. The catch is the MAC, not redundancy.
            backend
                .reconstruct(z.value_shares())
                .expect("an in-reduce deviation leaves a consistent degree-t sharing");

            assert!(
                matches!(
                    session.mac_check(std::slice::from_ref(&z)),
                    Err(MpcError::MacCheckFailed { .. })
                ),
                "coordinated in-reduce deviation (delta_v = {:?}, delta_m = {:?}) must abort",
                value_delta,
                mac_delta
            );
        }
    }

    /// `mac_check` of a clean degree-2t-style product (`auth_mul`) on an unequal
    /// challenge batch is sound: a single forged value among several is caught even
    /// when batched with honest values (random-linear-combination batching).
    #[test]
    fn batched_check_catches_one_bad_value_among_many() {
        let backend = ShamirBackend::new_seeded(5, 0x9999).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let v0 = session.authenticated_share(Fp::new(11));
        let v1 = session.authenticated_share(Fp::new(22));
        let v2_bad = tamper_value(&session.authenticated_share(Fp::new(33)));
        // Honest pair passes.
        session
            .mac_check(&[v0.clone(), v1.clone()])
            .expect("honest batch passes");
        // Add the bad one → caught.
        assert!(matches!(
            session.mac_check(&[v0, v1, v2_bad]),
            Err(MpcError::MacCheckFailed { .. })
        ));
    }

    /// Out-of-range operands and `n < 2t+1` are descriptive errors (fail-closed), not
    /// silent wrong verdicts.
    #[test]
    fn fails_closed_on_bad_inputs() {
        let backend = ShamirBackend::new_seeded(5, 1).unwrap();
        // Operand at/over 2^COMPARE_BITS.
        let over = Fp::new(1u64 << COMPARE_BITS);
        assert!(matches!(
            experimental_tamper_evident_greater_than(&backend, over, Fp::new(1)),
            Err(MpcError::Protocol(_))
        ));
        assert!(matches!(
            experimental_tamper_evident_threshold(&backend, over, Fp::new(1)),
            Err(MpcError::Protocol(_))
        ));
    }

    /// The range error reports the bound only: the public bit-width / exclusive
    /// bound and the operand POSITION, never the private operand's own value in
    /// decimal or hex.
    #[test]
    fn range_error_message_carries_no_operand_value() {
        const DISTINCTIVE: u64 = 0x1DEA_DBEE_FCAF_E777;
        const { assert!(DISTINCTIVE >= (1u64 << COMPARE_BITS) && DISTINCTIVE < P) };
        let forbidden = [
            format!("{}", DISTINCTIVE),
            format!("{:x}", DISTINCTIVE),
            format!("{:X}", DISTINCTIVE),
        ];
        let backend = ShamirBackend::new_seeded(5, 1).unwrap();
        let refusals = [
            experimental_tamper_evident_greater_than(&backend, Fp::new(DISTINCTIVE), Fp::new(1)),
            experimental_tamper_evident_greater_than(&backend, Fp::new(1), Fp::new(DISTINCTIVE)),
        ];
        for refusal in refusals {
            let msg = match refusal.unwrap_err() {
                MpcError::Protocol(m) => m,
                other => panic!("expected a Protocol range error, got {:?}", other),
            };
            assert!(msg.contains("out of range"), "not a range error: {}", msg);
            assert!(msg.contains("2^60"), "the bound is missing from: {}", msg);
            for form in &forbidden {
                assert!(
                    !msg.contains(form.as_str()),
                    "the range error carried the operand value {}: {}",
                    form,
                    msg
                );
            }
        }
    }

    /// The empty MAC-check is a no-op pass (nothing to verify before nothing is
    /// opened) — the OWA-safe boundary.
    #[test]
    fn empty_mac_check_passes() {
        let backend = ShamirBackend::new_seeded(3, 7).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        session.mac_check(&[]).unwrap();
    }

    /// auth_mul value bound: a sharing whose value is P-1 (max) still authenticates
    /// and round-trips (no overflow in the MAC mult).
    #[test]
    fn auth_mul_extreme_values_round_trip() {
        let backend = ShamirBackend::new_seeded(5, 0xF1F1).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let x = session.authenticated_share(Fp::new(P - 1));
        let y = session.authenticated_share(Fp::new(2));
        let z = session.auth_mul(&x, &y).unwrap();
        session.mac_check(std::slice::from_ref(&z)).unwrap();
        assert_eq!(
            backend.reconstruct(z.value_shares()).unwrap(),
            Fp::new(P - 1).mul(Fp::new(2))
        );
    }

    // ---- tamper helpers (test-only) --------------------------------------------

    /// Corrupt the VALUE sharing of an authenticated share into a **consistent**
    /// degree-`t` sharing of a DIFFERENT value (add δ to EVERY share's `y`, shifting
    /// the constant term `value → value + δ`) WITHOUT touching the MAC. This is the
    /// canonical Hole-2 deviation: a perfectly consistent codeword of the wrong value,
    /// which Reed–Solomon CANNOT detect (it is a valid degree-`t` sharing) — only the
    /// IT-MAC catches it, because `m = α·value` no longer holds for `value + δ` and the
    /// party cannot fix the MAC without knowing `α`. Tampering a single off-curve point
    /// instead would just be RS-corrected at `n > 2t+1`, which is NOT what the MAC-check
    /// is the defense for. We rebuild via the crate-internal constructor (fields private).
    fn tamper_value(av: &AuthenticatedShare) -> AuthenticatedShare {
        let delta = Fp::new(1);
        let value: Vec<Share> = av
            .value_shares()
            .iter()
            .map(|s| Share {
                x: s.x,
                y: s.y.add(delta),
            })
            .collect();
        crate::authenticated::AuthenticatedShare::new(value, av.mac_shares().to_vec()).unwrap()
    }

    /// Corrupt the MAC sharing instead (consistently shift the MAC's secret by δ) —
    /// the dual deviation; the check binds value and MAC so a wrong MAC is caught too.
    fn tamper_mac(av: &AuthenticatedShare) -> AuthenticatedShare {
        let delta = Fp::new(1);
        let mac: Vec<Share> = av
            .mac_shares()
            .iter()
            .map(|s| Share {
                x: s.x,
                y: s.y.add(delta),
            })
            .collect();
        crate::authenticated::AuthenticatedShare::new(av.value_shares().to_vec(), mac).unwrap()
    }

    /// The tamper-evident path's twin refusals are value-free as well: the
    /// operand range check and the non-boolean verdict coercion.
    #[test]
    fn tamper_evident_refusals_render_no_field_element() {
        let shown = |e: &MpcError| format!("{} || {:?}", e, e);

        let operand = (1u64 << COMPARE_BITS) + 838_383;
        let err = check_in_range("threshold", Fp::new(operand)).unwrap_err();
        let text = shown(&err);
        assert!(
            !text.contains("838383") && !text.contains(&operand.to_string()),
            "the operand must not be rendered: {}",
            text
        );
        assert!(
            text.contains("`threshold`") && text.contains("out of range"),
            "{}",
            text
        );

        let err = verdict_bit(Fp::new(515_151)).unwrap_err();
        let text = shown(&err);
        assert!(!text.contains("515151"), "{}", text);
        assert!(text.contains("non-boolean"), "{}", text);
    }
}
