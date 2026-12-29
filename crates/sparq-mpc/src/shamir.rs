// [OPUS-4.8] Honest-majority Shamir secret-sharing backend (M3, first concrete MpcBackend).
//! Shamir `t`-of-`n` secret sharing — the first concrete [`MpcBackend`] (M3).
//!
//! Architecture refs: §3.1 (secret-sharing families), §4.2 (trust model:
//! **honest-majority** is the stated first target), §4.3 step 4 (the secure
//! computation over secret-shared per-source values). Skill `mpc-protocols`:
//! "honest-majority … semi-honest among *cooperating* holders … is the viable
//! first target".
//!
//! ## Scheme chosen: Shamir `t`-of-`n` over `F_p` — and WHY (vs replicated 3PC)
//!
//! The driving use case is the **four flatmates** (`research/…architecture.md`
//! §2; Wright CEUR Vol-4085): N *cooperating* holders, each with a private
//! payslip value, jointly proving a cumulative aggregate without revealing
//! individual values. Two honest-majority candidates from the skill:
//!
//! - **Replicated 3PC secret sharing** is the *performance* sweet spot
//!   (1 element / mult-gate) **but is fixed at n = 3**: each of three parties
//!   holds two of three additive shares, assuming ≥2-of-3 non-colluding compute
//!   parties. It does **not** generalise to "four flatmates", or five, or any N.
//! - **Shamir `t`-of-`n`** uses a degree-`t` random polynomial whose constant
//!   term is the secret; honest-majority means `t < n/2`. It **generalises to
//!   any N** (the flatmate count is a deployment parameter, not a constant baked
//!   into the protocol), additions/linear combinations are **local / non-
//!   interactive** (free — no rounds), and reconstruction is exact Lagrange
//!   interpolation. The cumulative-salary aggregate is a *pure linear function*
//!   of the per-holder inputs, so under Shamir it costs **zero communication
//!   rounds** for the arithmetic itself — the dominant honest-majority win for
//!   THIS computation.
//!
//! **Decision (resolving Q2 for v1): Shamir `t`-of-`n`, honest-majority,
//! semi-honest.** It matches the "any number of cooperating flatmates" shape
//! that replicated-3PC cannot, and the aggregate we secure first is linear, so
//! Shamir's free-addition property is exactly the right cost profile. Replicated
//! 3PC would be the choice only if N were pinned at 3 and multiplication-heavy.
//!
//! ## Security model — stated explicitly (do not paper over)
//!
//! - **Honest-majority, semi-honest (honest-but-curious).** Privacy holds as
//!   long as **fewer than `t+1`** parties pool their shares. With threshold `t`,
//!   any set of `≤ t` shares is information-theoretically independent of the
//!   secret (Shamir 1979): `t` points leave one degree of freedom, so every
//!   candidate secret is equally consistent. The honest-majority instantiation
//!   sets `t = ⌊(n-1)/2⌋`, so a strict majority of honest parties cannot have
//!   their shares completed into the secret by the minority.
//! - **What each party learns:** ONLY its own share(s) of each input and of the
//!   result, plus the disclosed reconstructed output. It learns nothing about
//!   another holder's private input (confidentiality, guarantee (A)).
//! - **NOT in scope for v1:** active/malicious deviation (guarantee (D)). A
//!   semi-honest party follows the protocol; a malicious one could feed
//!   inconsistent shares. Malicious honest-majority (≈2× cost, e.g. with
//!   information-theoretic MACs / verifiable secret sharing) is a *future*
//!   hardening behind the SAME [`MpcBackend`] trait — see [`crate::backend`] doc
//!   and PLAN M3/M4. We do NOT claim malicious security here.
//!
//! ## Randomness (sq-1vt: CSPRNG, resolved) [OPUS-4.8]
//!
//! The masking polynomial coefficients and the equality-test mask need
//! randomness, and that randomness is **security-critical**: if it is
//! predictable, shares and masks become predictable and confidentiality
//! collapses (sq-1vt). The randomness therefore comes through the [`crate::rng`]
//! seam:
//!
//! - The **production / default** path ([`ShamirBackend::new`] →
//!   [`ShamirBackend::dealer`]) mints a fresh [`crate::rng::SecureRng`] — a
//!   ChaCha20 CSPRNG seeded from OS entropy — for each dealing session. Field
//!   elements are drawn uniformly via rejection sampling (no modulo bias).
//! - A **deterministic, seedable** path (`ShamirBackend::new_seeded`, gated
//!   behind `#[cfg(any(test, feature = "insecure-test-rng"))]` — so not an
//!   intra-doc link in default builds) drives the
//!   in-process multi-party SIMULATION and its differential/stress tests
//!   reproducibly. It is feature-gated out of normal builds: the real masking
//!   path cannot reach the deterministic RNG. No security is claimed for it.
//!
//! Crucially the live RNG state lives on a short-lived [`ShamirDealer`], not on
//! the `Clone`-able [`ShamirBackend`] config — so cloning a backend never
//! duplicates (and thus reuses) a CSPRNG keystream. Each `dealer()` call gets
//! independent randomness.

use crate::backend::{
    BackendInfo, MaliciousSecurity, MpcBackend, OperatorClass, SecurityDescriptor,
};
use crate::field::{Fp, P};
use crate::holder::Holder;
use crate::joint_mac::MacSource;
use crate::partial::{HolderId, MpcError, PartialResult};
use crate::randomness::{
    checked_shared_zero_2t, checked_vss_own_input, require_source_matches, DistributedRandomness,
};
use crate::rng::{MpcRng, SecureRng};

/// A single Shamir share: the polynomial evaluated at a party's nonzero point.
/// `x` is the party index (1-based; the secret sits at `x = 0`), `y = f(x)`.
///
/// [OPUS-4.8] sq-u8a8: derives [`zeroize::Zeroize`] so secret share material
/// (`y = f(x)`, and for the MAC sharing `[α]`/`[α·x]`, every share `y`) can be
/// scrubbed by the secret containers that own it. `Share` is `Copy`, so it cannot
/// itself implement `Drop`; the zeroize-on-drop lives on the owning secret type
/// (e.g. `MacKey`). Hygiene only — `Zeroize` adds a scrub method, it changes no
/// sharing/reconstruction arithmetic.
/// `Debug` is hand-written, not derived: `y` is the share value, and a derived
/// `Debug` would print it from EVERY container that holds a `Share` — a message
/// frame, a candidate's match bit, an authenticated sharing, a keyed-row set — so
/// one stray `{:?}` in a log line or a panic message would carry share values with
/// it. The rendering keeps the evaluation point `x`, which is the party index and
/// public by construction, and redacts `y`.
///
/// Note for anyone changing this: `Debug` here must stay independent of `y`, and
/// must NOT become the basis of a map key. The places in this crate that do build
/// keys from a `Debug` rendering — `bounded_path::dedup_endpoint_pairs`,
/// `hidden_path::endpoint_key` and `PredicatedEdges::node_domain` — format `Term`
/// values, never a `Share`, so they are unaffected by this impl.
#[derive(Clone, Copy, PartialEq, Eq, zeroize::Zeroize)]
pub struct Share {
    /// The evaluation point (party index, always `>= 1`). `x = 0` is reserved
    /// for the secret and is never handed to a party.
    pub x: u64,
    /// The share value `f(x)` in `F_p`.
    pub y: Fp,
}

impl std::fmt::Debug for Share {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Share")
            .field("x", &self.x)
            .field("y", &"<redacted>")
            .finish()
    }
}

/// How a [`ShamirBackend`] seeds the masking RNG for each dealing session.
///
/// This is a *descriptor*, not live RNG state — it is cheaply `Clone`/`Copy` and
/// carries no keystream, so cloning a backend can never duplicate (and reuse) a
/// CSPRNG. The live randomness is minted per session by [`ShamirBackend::dealer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RngSource {
    /// **Production / default.** Each dealing session gets a fresh
    /// [`SecureRng`] (ChaCha20 CSPRNG) seeded from OS entropy. This is the only
    /// variant a default-feature build can construct (sq-1vt).
    Os,
    /// **Test/benchmark only.** Deterministic, seedable masking RNG for
    /// reproducible simulation. Gated out of normal builds.
    #[cfg(any(test, feature = "insecure-test-rng"))]
    InsecureSeed(u64),
}

/// Honest-majority Shamir `t`-of-`n` secret-sharing backend (the immutable
/// *configuration*).
///
/// `n` = number of compute parties (= holders in the flatmate model); the
/// privacy threshold is `t = ⌊(n-1)/2⌋` (honest majority). The backend holds NO
/// live RNG state — only `n`, `t`, and the `RngSource` descriptor (private) — so it is
/// freely `Clone`-able without ever cloning a CSPRNG keystream. The masking
/// randomness lives on the short-lived [`ShamirDealer`] minted by [`Self::dealer`].
///
/// The backend is the *coordinator-free* description of the scheme; the
/// in-process multi-party simulation that runs the parties is driven by
/// [`MpcBackend::run_secure`] + the helpers below, which is what the differential
/// tests exercise.
#[derive(Debug, Clone)]
pub struct ShamirBackend {
    n: usize,
    t: usize,
    rng_source: RngSource,
}

impl ShamirBackend {
    /// Build a **production** honest-majority backend for `n` parties (`n >= 2`).
    /// Refuses `n > crate::robust::MAX_ROBUST_SHARES` with [`MpcError::Protocol`].
    /// The privacy threshold is the honest-majority maximum `t = ⌊(n-1)/2⌋`: any
    /// `<= t` colluding parties learn nothing; reconstruction needs `>= t+1`.
    /// **With `n = 2` this gives `t = 0`: every share equals the secret, so nothing is
    /// hidden.** Hiding inputs takes `n >= 3`.
    ///
    /// Masking randomness comes from a fresh OS-seeded ChaCha20 CSPRNG per
    /// dealing session — the only RNG this constructor wires in (sq-1vt). There
    /// is no seed parameter: a real masking RNG must not be predictable. For a
    /// reproducible test simulation use `Self::new_seeded` (test-gated, so not an
    /// intra-doc link in default builds).
    pub fn new(n: usize) -> Result<Self, MpcError> {
        Self::with_source(n, RngSource::Os)
    }

    /// Build a backend whose masking RNG is a **deterministic, seedable**
    /// SplitMix64 — **for reproducible tests / benchmarks ONLY**. Gated behind
    /// `#[cfg(any(test, feature = "insecure-test-rng"))]` so the real protocol
    /// cannot construct it. The masks it produces are predictable; never use it
    /// for a real deployment (that is the sq-1vt weakness).
    /// The party-count bounds are the same as [`Self::new`].
    #[cfg(any(test, feature = "insecure-test-rng"))]
    pub fn new_seeded(n: usize, seed: u64) -> Result<Self, MpcError> {
        Self::with_source(n, RngSource::InsecureSeed(seed))
    }

    fn with_source(n: usize, rng_source: RngSource) -> Result<Self, MpcError> {
        if n < 2 {
            return Err(MpcError::Protocol(
                "Shamir honest-majority backend needs n >= 2 parties".into(),
            ));
        }
        Self::check_share_count(n)?;
        let t = (n - 1) / 2;
        Ok(ShamirBackend { n, t, rng_source })
    }

    fn check_share_count(n: usize) -> Result<(), MpcError> {
        let cap = crate::robust::MAX_ROBUST_SHARES;
        if n > cap {
            return Err(MpcError::Protocol(format!(
                "Shamir backend: share count {n} exceeds MAX_ROBUST_SHARES={cap}"
            )));
        }
        Ok(())
    }

    /// **Test-only escape hatch** that builds a backend with an EXPLICIT threshold
    /// `t`, bypassing the honest-majority `t = ⌊(n−1)/2⌋` rule, so deficient
    /// configurations (`n < 2t+1`, which the public constructors can never build)
    /// can be handed to the fail-closed precondition checks (e.g. the secure
    /// comparison's `n >= 2t+1` guard, sq-rrz4). It uses the seedable insecure RNG.
    /// The reconstruction share cap is still enforced.
    /// NEVER a production path — it deliberately violates the security invariant the
    /// real constructors enforce. `[OPUS-4.8]`
    #[cfg(test)]
    pub(crate) fn with_unchecked_threshold(n: usize, t: usize) -> Result<Self, MpcError> {
        Self::check_share_count(n)?;
        Ok(ShamirBackend {
            n,
            t,
            rng_source: RngSource::InsecureSeed(0xDEAD_BEEF),
        })
    }

    /// Number of compute parties.
    pub fn parties(&self) -> usize {
        self.n
    }

    /// The privacy threshold `t`: any subset of `<= t` parties' shares is
    /// independent of the secret.
    pub fn threshold(&self) -> usize {
        self.t
    }

    /// The reconstruction-hardening level this `(n, t)` configuration delivers at the
    /// degree-`t` reconstruction (WI-1, parent bead sq-uu0u), derived purely from
    /// the RS redundancy `n − (t + 1)`. See [`MaliciousSecurity`] and
    /// [`crate::robust::reconstruct_robust`] for the bound; surfaced via
    /// [`MpcBackend::info`]. `[OPUS-4.8]`
    pub fn malicious_security(&self) -> MaliciousSecurity {
        // No redundancy at exactly `t+1` shares: tampering is information-
        // theoretically undetectable, so claim nothing.
        if self.n <= self.t + 1 {
            return MaliciousSecurity::SemiHonestOnly;
        }
        // RS / Berlekamp–Welch correction budget at degree `t`.
        let max_cheaters = (self.n - self.t - 1) / 2;
        if max_cheaters == 0 {
            // One redundant share lets us cross-check and detect, but not correct.
            MaliciousSecurity::HonestMajorityAbort
        } else {
            MaliciousSecurity::HonestMajorityRobust { max_cheaters }
        }
    }

    /// [OPUS-4.8] sq-mq8q — the RS/Berlekamp–Welch correction budget
    /// `e = ⌊(n − degree − 1)/2⌋` at a given reconstruction `degree`, or `None`
    /// when there is NO redundancy (`n <= degree + 1`, so tampering is
    /// information-theoretically undetectable). Shared by the per-operator
    /// reporting below: the linear aggregate opens at `degree = t`, the equality
    /// join at `degree = 2t`.
    fn rs_correction_budget(&self, degree: usize) -> Option<usize> {
        if self.n <= degree + 1 {
            None
        } else {
            Some((self.n - degree - 1) / 2)
        }
    }

    /// [OPUS-4.8] sq-mq8q — the three-axis [`SecurityDescriptor`] for one
    /// [`OperatorClass`] at THIS `(n, t)`. Guarantees genuinely differ per
    /// operator (the degree-`t` aggregate carries RS redundancy for every valid
    /// honest-majority `(n, t)` and is robust; the degree-`2t` equality open has
    /// ZERO redundancy at `n = 2t+1` and is semi-honest-only there), so one
    /// backend-level bit would lie. Surfaced via [`MpcBackend::operator_security`].
    pub fn operator_descriptor(&self, operator: OperatorClass) -> SecurityDescriptor {
        match operator {
            // Linear aggregate: degree-`t` open. Has redundancy for every valid
            // honest-majority `t = ⌊(n−1)/2⌋`, so in practice it never hits the
            // no-redundancy branch — but we still match `None` explicitly rather
            // than collapsing it into `e = 0`. `unwrap_or(0)` would map the
            // no-redundancy case (tampering information-theoretically undetectable)
            // onto the SAME `e = 0` detect-and-abort descriptor as the
            // one-redundant-share case, over-claiming detection where there is
            // none. Mirror the `EqualityJoin` arm: `None` → `semi_honest_only`.
            // `[OPUS-4.8]` (Copilot review #87).
            OperatorClass::LinearAggregate => match self.rs_correction_budget(self.t) {
                None => SecurityDescriptor::semi_honest_only(self.n, self.t),
                Some(e) => SecurityDescriptor::shamir_degree_recon(self.n, self.t, e),
            },
            // Equality / hidden-value join: degree-`2t` open. No redundancy at
            // `n = 2t+1` (odd-`n` honest majority) → semi-honest-only; otherwise
            // the RS budget at degree `2t` decides detect-and-abort vs robust.
            OperatorClass::EqualityJoin => match self.rs_correction_budget(2 * self.t) {
                None => SecurityDescriptor::semi_honest_only(self.n, self.t),
                Some(e) => SecurityDescriptor::shamir_degree_recon(self.n, self.t, e),
            },
            // Comparison (`<`,`≤`,`>`, threshold) IS realized in-crypto now
            // (sq-rrz4, [`crate::compare`]): bit-decomposition MSB-first comparison
            // that chains multiplications through `degree_reduce` and opens ONLY the
            // verdict bit. Its security is honest-majority **semi-honest-only**, NOT
            // malicious: each step's degree reduction re-shares with no in-protocol
            // check that a deviating party re-shared honestly (the same boundary as
            // the degree-`2t` equality open / `degree_reduce` itself). The final
            // verdict opens at degree `t` (so the WI-1 RS checker still detects a
            // tampered FINAL open where `n > t+1`), but a cheat INSIDE a re-sharing
            // round is undetected — so we report the honest semi-honest-only
            // baseline for the WHOLE chain rather than over-claim the degree-`t`
            // open's detection. Malicious hardening (IT-MACs / verifiable resharing)
            // is the same deferred seam as the rest of the backend
            // (research/mpc-security-models-and-benchmarks.md §3, §8 steps 5–6).
            OperatorClass::Comparison => SecurityDescriptor::semi_honest_only(self.n, self.t),
        }
    }

    /// Mint a fresh [`ShamirDealer`] with **independent** masking randomness for
    /// one dealing session. In production this seeds a brand-new OS-seeded
    /// ChaCha20 CSPRNG — so two dealers from the same (or a cloned) backend draw
    /// independent, unpredictable masks, never a reused keystream.
    pub fn dealer(&self) -> ShamirDealer {
        #[cfg(test)]
        dealer_mints::bump();
        let rng: Box<dyn MpcRng> = match self.rng_source {
            RngSource::Os => Box::new(SecureRng::from_os()),
            #[cfg(any(test, feature = "insecure-test-rng"))]
            RngSource::InsecureSeed(seed) => Box::new(crate::rng::InsecureTestRng::new(seed)),
        };
        ShamirDealer {
            n: self.n,
            t: self.t,
            rng,
            #[cfg(test)]
            dealt: 0,
        }
    }

    /// Reconstruct the secret `f(0)` from `>= t+1` shares. Fewer than `t+1`
    /// shares is a protocol error (the whole point of the threshold). Shares must
    /// have distinct `x`. RNG-free.
    ///
    /// **Consistency-checked / robust (sq-m34i, WI-1).** When redundancy is
    /// present (`n > t+1`) this routes through [`crate::robust::reconstruct_robust`]:
    /// it verifies all points lie on one degree-`t` polynomial, CORRECTS up to
    /// `e = ⌊(n−t−1)/2⌋` tampered shares (returning the true secret), and aborts
    /// with [`MpcError::Tampered`] on any inconsistency it cannot repair —
    /// addressing the malicious-security gap (D) for share opens at the Shamir layer (parent bead
    /// sq-uu0u). On clean input it returns exactly the same value as plain
    /// Lagrange (no behaviour change). At exactly `t+1` shares (no redundancy)
    /// tampering is information-theoretically undetectable, so it falls back to
    /// plain Lagrange and makes NO detection claim.
    pub fn reconstruct(&self, shares: &[Share]) -> Result<Fp, MpcError> {
        crate::robust::reconstruct_robust(shares, self.t)
    }
}

/// Test-only tally of how many [`ShamirDealer`]s have been minted on the current
/// thread, so a test can pin the number of dealers ONE protocol run mints — the
/// "one fresh dealer per run" contract the public entry points document.
///
/// The counter is `#[cfg(test)]` and write-only from `dealer()`: it observes the
/// mint and changes nothing about it. Each `#[test]` runs on its own thread, so a
/// test owns its own tally; `reset()` then `count()` brackets the run to measure.
#[cfg(test)]
pub(crate) mod dealer_mints {
    use std::cell::Cell;

    thread_local! {
        static MINTS: Cell<usize> = const { Cell::new(0) };
    }

    /// Record one mint. Called by [`super::ShamirBackend::dealer`].
    pub(crate) fn bump() {
        MINTS.with(|c| c.set(c.get() + 1));
    }

    /// Zero this thread's tally, so the next [`count`] covers only what follows.
    pub(crate) fn reset() {
        MINTS.with(|c| c.set(0));
    }

    /// Mints recorded on this thread since the last [`reset`].
    pub(crate) fn count() -> usize {
        MINTS.with(Cell::get)
    }
}

/// A short-lived dealer holding **live masking randomness** for one sharing
/// session. It owns the CSPRNG (production) / deterministic PRNG (test) and is
/// the only thing that draws masking field elements. Created by
/// [`ShamirBackend::dealer`]; not `Clone` (its RNG state must not be duplicated).
pub struct ShamirDealer {
    n: usize,
    t: usize,
    rng: Box<dyn MpcRng>,
    /// **Test-only.** Sharings made by [`Self::share`], re-sharings included.
    #[cfg(test)]
    pub(crate) dealt: usize,
}

impl std::fmt::Debug for ShamirDealer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShamirDealer")
            .field("n", &self.n)
            .field("t", &self.t)
            .field("rng", &"<live masking RNG>")
            .finish()
    }
}

impl ShamirDealer {
    /// Number of compute parties (mirrors the backend's).
    pub fn parties(&self) -> usize {
        self.n
    }

    /// The privacy threshold `t` (mirrors the backend's).
    pub fn threshold(&self) -> usize {
        self.t
    }

    /// Draw one uniform field element from the masking RNG (advances state).
    /// Used by the equality-test mask. Rejection-sampled for exact uniformity
    /// (see [`crate::rng`]).
    pub fn draw_fp(&mut self) -> Fp {
        self.rng.next_fp()
    }

    /// Draw a uniform **nonzero** field element. The equality mask must be
    /// nonzero (a zero mask would open `m = 0` even for unequal keys).
    pub fn draw_nonzero_fp(&mut self) -> Fp {
        self.rng.next_nonzero_fp()
    }

    /// [OPUS-4.8] sq-g7t5 — draw one **exactly-unbiased** uniform random bit
    /// (`0` or `1`) directly from the masking RNG. Takes the LSB of a raw
    /// `next_u64()` draw, which is uniform because the CSPRNG output is uniform
    /// over all `2^64` words (so its low bit is `Pr[0] = Pr[1] = 1/2`). This is
    /// the source the bit-decomposition mask needs; it deliberately does NOT go
    /// through [`draw_fp`](Self::draw_fp), whose `[0, p)` output (`p = 2^61−1`
    /// odd) has a `~2^{-61}`-biased LSB — negligible, but the bit-mask soundness
    /// argument is cleaner when the source is *exactly* uniform.
    pub fn draw_bit(&mut self) -> u64 {
        self.rng.next_u64() & 1
    }

    /// Secret-share one field element into `n` shares on a fresh degree-`t`
    /// polynomial `f` with `f(0) = secret`. Free coefficients are uniform random
    /// from the masking RNG (a CSPRNG in production — sq-1vt).
    pub fn share(&mut self, secret: Fp) -> Vec<Share> {
        self.share_with_degree(secret, self.t)
    }

    /// `x` and its MAC `α·x`, each on its own fresh degree-`t` polynomial.
    fn authenticated_pair(&mut self, alpha: Fp, x: Fp) -> (ShareVec, ShareVec) {
        (self.share(x), self.share(alpha.mul(x)))
    }

    /// [`Self::share`] with a random polynomial of the given degree.
    pub(crate) fn share_with_degree(&mut self, secret: Fp, degree: usize) -> Vec<Share> {
        #[cfg(test)]
        {
            self.dealt += 1;
        }
        // f(z) = secret + c_1 z + ... + c_degree z^degree.
        let mut coeffs = Vec::with_capacity(degree + 1);
        coeffs.push(secret);
        for _ in 0..degree {
            coeffs.push(self.rng.next_fp());
        }
        (1..=self.n as u64)
            .map(|x| Share {
                x,
                y: eval_poly(&coeffs, Fp::new(x)),
            })
            .collect()
    }

    /// [OPUS-4.8] sq-dwb5 — **batched / vector secret sharing.** Share a whole
    /// `Vec<Fp>` element-wise: each `values[i]` gets its OWN fresh, INDEPENDENT
    /// degree-`t` masking polynomial, yielding one sharing (`ShareVec`) per
    /// element. The returned `Vec<ShareVec>` is *positionally* row-bound: output
    /// index `i` is the sharing of `values[i]` — the documented row-binding
    /// contract (see [`crate::batched::BatchedShares`]).
    ///
    /// **Why one fresh polynomial per element (NOT one polynomial carrying all
    /// values).** A single masking polynomial whose *coefficients* are the secrets
    /// would couple the elements: opening one element's evaluation would constrain
    /// the others, and `≤ t` parties' views would no longer be independent of the
    /// vector. Independent per-element polynomials preserve the exact single-scalar
    /// privacy guarantee for EVERY element simultaneously — any `≤ t` parties'
    /// shares of the whole batch are jointly independent of all the values (each
    /// element's masking coefficients are fresh, so the joint view is a product of
    /// independent uniform sharings). This is the standard batched-Shamir layout;
    /// it trades share count (`n·k`) for the unchanged per-element security.
    ///
    /// Linear ops ([`add_shares`] / [`scale`] / …) compose element-wise across two
    /// equally-sized batches, so a per-row secure aggregate is the element-wise
    /// fold of the per-holder batches — still zero communication rounds.
    pub fn share_batch(&mut self, values: &[Fp]) -> Vec<ShareVec> {
        values.iter().map(|&v| self.share(v)).collect()
    }

    /// **BGW/GRR degree-reduction round (sq-dvuc).** Reduce a degree-`2t` product
    /// sharing back to a fresh degree-`t` sharing of the SAME secret, so that
    /// secret-shared multiplications can **chain** (`a·b·c`, secure comparison /
    /// threshold, conjunctive hidden-pattern joins) instead of being limited to a
    /// single non-reducing product ([`mul_shares_raw`]). `[OPUS-4.8]`
    ///
    /// This is the standard **BGW** reduction with a **public recombination
    /// vector** (Gennaro–Rabin–Rabin'98 simplification of BGW'88), run over the
    /// in-process party simulation:
    ///
    /// 1. The component-wise product `h_i = f(x_i)·g(x_i)` of two degree-`t`
    ///    sharings lies on a degree-`2t` polynomial `H` with `H(0) = a·b` (the
    ///    secret product). Reconstructing `H(0)` from its first `2t+1` evaluation
    ///    points is a FIXED public linear map — the Lagrange-at-0 weights
    ///    `λ_1..λ_{2t+1}`: `H(0) = Σ_i λ_i · h_i`.
    /// 2. Each simulated party `i` (`i = 1..2t+1`) **re-shares** its own degree-`2t`
    ///    share value `h_i` under a FRESH, INDEPENDENT degree-`t` polynomial
    ///    (`[h_i]_t`), using this dealer's masking RNG — a fresh OS-seeded ChaCha20
    ///    CSPRNG in production (sq-1vt). This is the one (simulated) communication
    ///    round.
    /// 3. Every party then locally applies the SAME public recombination vector to
    ///    the sub-shares it received: `[a·b]_t = Σ_i λ_i · [h_i]_t`. Because the
    ///    `λ_i` are public scalars and the `[h_i]_t` are degree-`t` sharings, the
    ///    result is a degree-`t` sharing whose secret is `Σ_i λ_i·H(x_i) = H(0) =
    ///    a·b` — a fresh degree-`t` sharing of the original product.
    ///
    /// **Precondition (fail-closed):** `degree_reduce` requires `n >= 2t+1` (so a
    /// degree-`2t` polynomial is determined by the `n` party points and the `2t+1`
    /// recombination points exist). The honest-majority constructor already fixes
    /// `t = ⌊(n−1)/2⌋`, so every backend `Self` builds satisfies this; the check is
    /// here to fail with a descriptive [`MpcError::Protocol`] rather than panic if a
    /// short / mis-built share vector is ever passed. The input must be the full
    /// `n`-party degree-`2t` sharing on the canonical points `x = 1..n`, **in
    /// order** — this is now ENFORCED (sq-dvuc / Copilot #119): the reduction is a
    /// FIXED public linear map that pairs the recombination weights and the fresh
    /// sub-sharings with the input shares *by position*, so a permuted or
    /// non-canonical input is rejected with [`MpcError::Protocol`] (fail-closed in
    /// BOTH debug and release builds) rather than silently mis-reduced. `[OPUS-4.8]`
    ///
    /// **Security model — UNCHANGED honest-majority / semi-honest (do not
    /// over-claim).** The reduction is the BGW reduction step under the SAME trust
    /// assumptions as the rest of this backend (module docs §"Security model"): it
    /// is correct and confidentiality-preserving when every party follows the
    /// protocol and at most `t` collude. It is **NOT** maliciously secure: a
    /// deviating party can feed an inconsistent re-sharing, and — exactly as for the
    /// degree-`2t` equality open at `n = 2t+1` — there is no in-protocol check here
    /// that detects it. Each fresh re-sharing draws its own random masking
    /// coefficients, so any `≤ t` parties' view of the sub-shares is independent of
    /// the reduced secret (the standard BGW privacy argument).
    /// See `research/mpc-security-models-and-benchmarks.md` §3 (the
    /// "general Shamir multiplication needs degree reduction" gap) and §6 step 6.
    ///
    /// **This primitive is not hardened — the AUTHENTICATED caller is (sq-km34.3).**
    /// The wrong-re-sharing deviation above ("Hole 2") is not detectable *here*, and
    /// this method makes no attempt to detect it: a party that re-shares `h_i + δ`
    /// emits a perfectly consistent degree-`t` codeword, so there is nothing for
    /// Reed–Solomon to flag even at over-provisioned `n`. It is COVERED one level up,
    /// on the authenticated path: [`MacSession::auth_mul`] calls this reduce TWICE
    /// over independent inputs (once for `[z]`, once for `[α·z] = reduce([α·x]·[y])`),
    /// so a `δ` injected into either reduce breaks the `m_z = α·z` relation, and
    /// [`MacSession::mac_check_and_open`] aborts once `[[z]]` is used as an operand or
    /// opened. A caller that uses this reduce directly,
    /// WITHOUT the MAC session, gets the semi-honest guarantee only.
    ///
    /// Returns a fresh degree-`t` sharing on the canonical points `x = 1..n`.
    pub fn degree_reduce(&mut self, shares_2t: &[Share]) -> Result<Vec<Share>, MpcError> {
        degree_reduce_through(self, shares_2t)
    }

    /// [OPUS-4.8] sq-81gd — **test-only INSTRUMENTED degree-reduce that injects a
    /// deviation `δ` INSIDE the BGW re-sharing step.** This reproduces
    /// [`Self::degree_reduce`] EXACTLY, except the `reshare_party`-th recombination
    /// party re-shares `h_i + δ` instead of its true sub-share `h_i` — the genuine
    /// "Hole 2" malicious deviation that a plain post-hoc share tamper cannot model.
    ///
    /// ## Why this is a DIFFERENT, harder attack than tampering the output sharing
    ///
    /// The honest reduce re-shares each `h_i` under a FRESH degree-`t` polynomial and
    /// recombines `Σ_i λ_i·[h_i]`. A deviating party who instead re-shares `h_i + δ`
    /// emits a **perfectly internally-consistent** degree-`t` codeword (`share()`
    /// always produces a valid sharing) — so the recombined output `[z]` is a *valid*
    /// degree-`t` sharing whose secret is `z + λ_i·δ`. There is NO off-curve point,
    /// NO degree inflation, NOTHING for Reed–Solomon / the robust open to detect:
    /// every party's share lies exactly on a consistent degree-`t` polynomial. This
    /// is structurally INDISTINGUISHABLE from an honest reduction of a different
    /// product. A post-hoc tamper that adds a uniform `δ` to every OUTPUT share's `y`
    /// (e.g. `auth_compare::tests::tamper_value`) reaches the same *observable* `[z]`,
    /// but it models tampering the RESULT, not a party deviating INSIDE the reduce;
    /// crucially it cannot be wired to drive a SOUND-vs-UNSOUND `auth_mul`
    /// discrimination (see [`MacSession::auth_mul_with_value_reduce_tamper_for_test`]),
    /// which is the property bead sq-81gd pins.
    ///
    /// The `secret_shift` out-param receives `λ_{reshare_party}·δ`, the exact amount
    /// the reduced secret was shifted — the caller uses it to construct the UNSOUND
    /// (`[z]·[α]`) MAC that would *track* the tampered value, so the regression test
    /// can show the unsound design fails to catch what the sound one catches.
    ///
    /// Only the recombination parties `0..2t+1` re-share, so `reshare_party` must be
    /// in that range. NOT part of any production path (`#[cfg(test)]`). `[OPUS-4.8]`
    #[cfg(test)]
    pub(crate) fn degree_reduce_tamper_inside_reshare_for_test(
        &mut self,
        shares_2t: &[Share],
        reshare_party: usize,
        delta: Fp,
        secret_shift: &mut Fp,
    ) -> Result<Vec<Share>, MpcError> {
        assert!(
            reshare_party < 2 * self.t + 1,
            "only the first 2t+1 recombination parties re-share"
        );
        assert_eq!(shares_2t.len(), self.n, "expected the full n-party sharing");

        let recomb_points: Vec<u64> = shares_2t[..2 * self.t + 1].iter().map(|s| s.x).collect();
        let lambdas = lagrange_zero_weights(&recomb_points);

        // The deviation: the `reshare_party`-th party re-shares `h_i + δ` instead of
        // `h_i`. `share()` still emits a perfectly consistent degree-t codeword — the
        // tamper is invisible to any consistency / RS check, exactly the Hole-2 point.
        let mut resharings: Vec<Vec<Share>> = Vec::with_capacity(2 * self.t + 1);
        for (i, s) in shares_2t[..2 * self.t + 1].iter().enumerate() {
            let to_share = if i == reshare_party {
                s.y.add(delta)
            } else {
                s.y
            };
            resharings.push(self.share(to_share));
        }

        // The reduced secret is shifted by exactly λ_{reshare_party}·δ.
        *secret_shift = lambdas[reshare_party].mul(delta);

        let mut reduced: Vec<Share> = shares_2t
            .iter()
            .map(|s| Share {
                x: s.x,
                y: Fp::zero(),
            })
            .collect();
        for (i, sub) in resharings.iter().enumerate() {
            let lambda = lambdas[i];
            for (out, sub_share) in reduced.iter_mut().zip(sub.iter()) {
                out.y = out.y.add(lambda.mul(sub_share.y));
            }
        }
        Ok(reduced)
    }

    /// Reconstruct (RNG-free). Like [`ShamirBackend::reconstruct`], this uses the
    /// consistency-checked / robust path (sq-m34i) when redundancy is present.
    pub fn reconstruct(&self, shares: &[Share]) -> Result<Fp, MpcError> {
        crate::robust::reconstruct_robust(shares, self.t)
    }

    /// **Begin an IT-MAC authenticated-sharing session (sq-km34.1).** Mints ONE
    /// session-global MAC key `α ∈ F_p` from this dealer's masking RNG (an
    /// OS-seeded ChaCha20 CSPRNG in production, sq-1vt), secret-shares it as a
    /// degree-`t` Shamir sharing `[α]`, and returns a [`MacSession`] that produces
    /// authenticated sharings `[[x]] = ([x], [α·x])` under that single key.
    ///
    /// **`α` is never returned and never reconstructed.** The cleartext `α` is
    /// drawn, immediately consumed to compute the MAC of each shared value, and
    /// kept ONLY inside the returned [`MacSession`] (which exposes no opening path);
    /// `[α]` lives behind the un-openable [`crate::authenticated::MacKey`]. The session
    /// verifies every multiplication gate and every opened value before it releases
    /// anything (design `research/mpc-malicious-security-design.md` §2); the exact
    /// property, and the trusted-dealer model it is stated in, are on
    /// [`MacSession::mac_check_and_open`].
    ///
    /// Consumes a fresh `α` per session: call [`ShamirBackend::dealer`] +
    /// `new_mac_session` once per protocol run so two sessions never reuse a key.
    /// `[OPUS-4.8]`
    pub fn new_mac_session(&mut self) -> MacSession<'_> {
        MacSession::begin(self).expect("a dealer's own sharing of the key cannot fail")
    }
}

/// [OPUS-4.8] sq-81gd — **test-only** selector for how
/// [`MacSession::auth_mul_with_value_reduce_tamper_for_test`] carries the output MAC.
/// It exists ONLY so the regression suite can run the SAME in-reduce VALUE tamper
/// against BOTH the sound and the (rejected) unsound MAC-carry and PROVE they
/// diverge — the production [`MacSession::auth_mul`] is hard-wired to the sound route
/// and offers no such toggle. `#[cfg(test)]`.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MacCarry {
    /// PRODUCTION route: `[α·z] = reduce([α·x]·[y])` — an INDEPENDENT reduce over the
    /// input MAC that never saw the VALUE-reduce tamper, so it holds the TRUE `α·z`
    /// and the batched check fires on a tampered value.
    SoundIndependentReduce,
    /// REJECTED route (design §2.4 "REJECTED variant"): `[α·z] = reduce([z]·[α])` from the
    /// just-reduced (tampered) value times `[α]`, so the MAC TRACKS the tampered
    /// value and the batched check is fooled (`σ = 0`). Used only to demonstrate the
    /// false-negative the sound route avoids.
    UnsoundFromValueTimesAlpha,
}

/// An **IT-MAC authenticated-sharing session** bound to a single session-global,
/// secret-shared MAC key `[α]` (design §2.1). Created by
/// [`ShamirDealer::new_mac_session`]; borrows the dealer so it can draw fresh
/// degree-`t` masking polynomials for each value AND each value's MAC sharing from
/// the same CSPRNG stream.
///
/// **`α` is structurally un-openable through this type.** The cleartext `α` is a
/// PRIVATE field, used only to compute `α·x` before sharing the MAC; there is no
/// public accessor that returns it or reconstructs `[α]`. The only key material a
/// caller can reach is the [`crate::authenticated::MacKey`] from [`Self::mac_key`],
/// which itself exposes no opening path (bead sq-km34.1 acceptance (2)).
/// `[OPUS-4.8]`
///
/// ## Without a dealer
///
/// `S` is where the key, the masks, the input sharings and the re-sharings come from. The
/// default is the trusted [`ShamirDealer`]. [`crate::coin_toss::CoinTossRandomness`] is the
/// other one: the parties make all of them together, and nobody ever holds `α`
/// ([`crate::joint_mac`]). The gates, the check and the opens are the same code for both.
#[allow(private_bounds)] // Only this crate can supply a source, because the checks rest on it.
pub struct MacSession<'a, S: MacSource = ShamirDealer> {
    /// Source of the fresh randomness for every value and MAC sharing of this session.
    source: &'a mut S,
    /// What the source knows of the session-global MAC key `α` — PRIVATE. For a dealer it is
    /// `α`, used only to compute `α·x` before sharing and never returned by any public method
    /// (acceptance (2)). For joint randomness it is nothing.
    alpha: S::KnownKey,
    /// The secret-shared, un-openable `[α]` handed to callers via [`Self::mac_key`]
    /// and consumed by the §2.3 add-constant MAC term.
    key: crate::authenticated::MacKey,
    /// Every operand [`Self::auth_mul`] has consumed since the last batched check. The
    /// next [`Self::mac_check_and_open`] verifies all of them. Secret shares: scrubbed by
    /// [`crate::authenticated::AuthenticatedShare`]'s own `Drop`.
    pending: Vec<crate::authenticated::AuthenticatedShare>,
    /// How many batched checks have run, so no two checks of this session share a coin
    /// context.
    checks: u64,
    /// Set when a batched check did not pass. A dead session refuses every further
    /// multiplication, check and open, so a caller cannot retry past an abort.
    aborted: bool,
    /// **Test-only.** What each batched check made public, in order.
    #[cfg(test)]
    transcript: Vec<CheckTranscript>,
    /// **Test-only.** The shares the parties report at one kind of open, computed from the
    /// true ones (a rushing adversary sees those first).
    #[cfg(test)]
    pub(crate) lie: Option<(OpenSite, Lie)>,
    /// **Test-only.** One deviation, injected at a chosen step of a protocol that runs on
    /// this session, so a test can try every step of the real path.
    #[cfg(test)]
    pub(crate) fault: Option<Fault>,
    /// **Test-only.** How many authenticated sharings this session has dealt.
    #[cfg(test)]
    pub(crate) shared: usize,
    /// **Test-only.** How many multiplications this session has run.
    #[cfg(test)]
    pub(crate) multiplied: usize,
    /// **Test-only.** The most multiplication operands that ever waited for a check.
    #[cfg(test)]
    pub(crate) most_pending: usize,
}

/// **Test-only.** One deviation by a corrupted party.
#[cfg(test)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum Fault {
    /// Move the value of the `.0`-th dealt sharing by `.1`, consistently, leaving its MAC.
    ShiftShare(usize, Fp),
    /// Turn the value of the `.0`-th dealt sharing into zero, leaving its MAC.
    ZeroShare(usize),
    /// Party 1 holds a wrong value share of the `.0`-th dealt sharing, so the shares no
    /// longer lie on a degree-`t` polynomial.
    InconsistentShare(usize),
    /// Move the value and the MAC that the `.0`-th multiplication outputs by `.1` and `.2`:
    /// what a party achieves by re-sharing a wrong sub-share in the two degree reductions.
    ShiftProduct(usize, Fp, Fp),
}

/// **Test-only.** Maps the true shares of one open to the shares the parties report.
#[cfg(test)]
pub(crate) type Lie = fn(&[Share]) -> Vec<Share>;

/// The three opens of [`MacSession::mac_check_and_open`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenSite {
    /// `W = Σ_j χ_j·v_j + ρ`.
    MaskedCombination,
    /// `s·σ`.
    MaskedSigma,
    /// One of the caller's values, after the check has passed.
    Value,
}

/// **Test-only.** The public values of one batched check: the coin and the two opens.
/// The confidentiality tests compare them with the quantities they must not equal.
#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct CheckTranscript {
    /// The check index the coin was bound to.
    pub(crate) check_index: u64,
    /// The challenge coefficients, operands first, then the caller's values.
    pub(crate) chis: Vec<Fp>,
    /// The opened masked combination `W = Σ_j χ_j·v_j + ρ`.
    pub(crate) masked_combination: Fp,
    /// The opened `s·σ`.
    pub(crate) masked_sigma: Fp,
    /// How many of the caller's values the check covered, besides the gate operands.
    pub(crate) values: usize,
    /// How many values were opened through the strict open after the check passed.
    pub(crate) opened: usize,
}

#[allow(private_bounds)]
impl<S: MacSource + std::fmt::Debug> std::fmt::Debug for MacSession<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the cleartext session MAC key α.
        f.debug_struct("MacSession")
            .field("source", &self.source)
            .field("alpha", &"<secret session MAC key α>")
            .field("key", &self.key)
            .field("pending_operands", &self.pending.len())
            .field("checks", &self.checks)
            .field("aborted", &self.aborted)
            .finish()
    }
}

// [OPUS-4.8] sq-u8a8: zeroize the cleartext session MAC key α on drop. `alpha`
// is the most sensitive secret in the MPC estate — it is the SPDZ-family
// authenticator that must never be opened (acceptance (2)) — so when the session
// ends we scrub it from memory rather than leaving it in freed stack/heap. The
// secret-shared `[α]` inside `key` (a `MacKey`) is scrubbed by `MacKey`'s own
// `Drop`. This is HYGIENE: it runs only at end-of-life, after every `α·x` MAC has
// already been minted, so it changes no protocol behaviour.
impl<S: MacSource> Drop for MacSession<'_, S> {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.alpha.zeroize();
    }
}

#[allow(private_bounds)]
impl<'a, S: MacSource> MacSession<'a, S> {
    /// Start a session: the source shares a fresh key.
    pub(crate) fn begin(source: &'a mut S) -> Result<Self, MpcError> {
        let (alpha, alpha_shares) = source.share_mac_key()?;
        let (_, t) = source.party_set();
        Ok(MacSession {
            source,
            alpha,
            key: crate::authenticated::MacKey::from_shares(alpha_shares, t),
            pending: Vec::new(),
            checks: 0,
            aborted: false,
            #[cfg(test)]
            transcript: Vec::new(),
            #[cfg(test)]
            lie: None,
            #[cfg(test)]
            fault: None,
            #[cfg(test)]
            shared: 0,
            #[cfg(test)]
            multiplied: 0,
            #[cfg(test)]
            most_pending: 0,
        })
    }

    /// The session's MAC key sharing `[α]` (un-openable). Clones the wrapper, which
    /// carries only the per-party shares of `α` — no cleartext key — so a caller
    /// can use it for the §2.3 add-constant MAC term
    /// ([`crate::authenticated::auth_add_constant`]) without any way to open `α`.
    pub fn mac_key(&self) -> crate::authenticated::MacKey {
        self.key.clone()
    }

    /// Share `values` with MACs. Their owner is party `owner`, or somebody who is not one of
    /// the parties (`None`). Index `i` of the result is the sharing of `values[i]`.
    ///
    /// What makes the sharings consistent, and what a corrupted owner can do, depends on the
    /// source: a dealer shares on the owner's behalf, and without one the owner shares and the
    /// parties check ([`crate::joint_mac`]). Neither says anything about the values.
    ///
    /// # Errors
    ///
    /// An error ends the session.
    pub fn share_inputs(
        &mut self,
        owner: Option<u64>,
        values: &[Fp],
    ) -> Result<Vec<crate::authenticated::AuthenticatedShare>, MpcError> {
        let pairs = self.step(|session| {
            session
                .source
                .share_inputs(&session.alpha, &session.key, owner, values)
        })?;
        pairs
            .into_iter()
            .map(|(value, mac)| self.admit(value, mac))
            .collect()
    }

    /// Take a freshly made sharing and its MAC into the session.
    fn admit(
        &mut self,
        value: ShareVec,
        mac: ShareVec,
    ) -> Result<crate::authenticated::AuthenticatedShare, MpcError> {
        #[cfg(test)]
        let value = self.fault_share(value);
        crate::authenticated::AuthenticatedShare::new(value, mac)
    }

    /// Run a step in which the parties exchange messages. If it fails, the session is dead.
    fn step<T>(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<T, MpcError>,
    ) -> Result<T, MpcError> {
        self.refuse_if_aborted()?;
        self.aborted = true;
        let out = run(self)?;
        self.aborted = false;
        Ok(out)
    }

    /// **MAC-carrying secret×secret multiplication** (sq-km34.3, design §2.4 route (a)).
    /// Given `[[x]] = ([x], [α·x])` and `[[y]] = ([y], [α·y])`, produce
    /// `[[z]] = ([z], [α·z])` with `z = x·y`, and record both operands for the next
    /// batched check.
    ///
    /// ## The two products
    ///
    /// 1. The VALUE `[z] = reduce([x]·[y])`: one degree-`2t` [`mul_shares_raw`], then one
    ///    BGW [`ShamirDealer::degree_reduce`].
    /// 2. The MAC `[α·z] = reduce([α·x]·[y])`, since `(α·x)·y = α·z`. This is an
    ///    independent reduce over *different* input shares than step 1.
    ///
    /// `degree_reduce`'s re-sharing is where a deviating party can re-share `h_i + δ` and
    /// produce a perfectly consistent degree-`t` sharing of a wrong product, which
    /// Reed–Solomon cannot see at any `n` (Hole 2). With net shifts `δ_v` in the value
    /// reduce and `δ_m` in the MAC reduce, the output is off by
    /// `m_z − α·z = δ_m − α·δ_v`, which is zero only if the adversary guesses `α`.
    /// Recomputing `[α·z]` as `reduce([z]·[α])` would lose this: that MAC tracks whatever
    /// value `[z]` ended up holding (`mac_carry_soundness_distinguished_by_in_reduce_tamper`).
    ///
    /// ## Why both operands are recorded
    ///
    /// The MAC carry reads `[y]` but not `[α·y]`, so on its own it adopts an error in `y`:
    /// if `[y]` holds `y + δ`, the gate returns `x·(y + δ)` with a matching MAC, and no
    /// check on `[[z]]` can tell. The gate therefore records `[[x]]` and `[[y]]`, and
    /// [`Self::mac_check_and_open`] verifies `m = α·v` for each of them before it opens
    /// anything. Recording operands covers every gate output that matters: an output is
    /// either used in a later gate, and recorded there, or it is opened, and checked there.
    ///
    /// Recording `x` is needed as well, although its error does propagate. An error `ε` in
    /// `x`'s MAC reaches the output as `ε·y`, which vanishes when `y = 0`; checking only the
    /// output would make the abort depend on a secret value and so reveal it.
    ///
    /// ## Cost
    ///
    /// Two products and two reduces instead of one of each (design §5), plus two recorded
    /// operands, which the next check folds in locally. No preprocessing phase (that is
    /// route (b) / the dishonest-majority continuation, sq-j5ok).
    pub fn auth_mul(
        &mut self,
        x: &crate::authenticated::AuthenticatedShare,
        y: &crate::authenticated::AuthenticatedShare,
    ) -> Result<crate::authenticated::AuthenticatedShare, MpcError> {
        self.refuse_if_aborted()?;
        let z_2t = mul_shares_raw(x.value_shares(), y.value_shares())?;
        // From the INPUT MAC [α·x], never from the just-reduced [z] times [α].
        let mac_2t = mul_shares_raw(x.mac_shares(), y.value_shares())?;
        let [z, mac] = self.step(|session| session.source.reduce([z_2t, mac_2t]))?;
        self.pending.push(x.clone());
        // A square has one operand; recording it twice would only cost a coefficient.
        if !std::ptr::eq(x, y) {
            self.pending.push(y.clone());
        }
        #[cfg(test)]
        {
            self.most_pending = self.most_pending.max(self.pending.len());
        }
        #[cfg(test)]
        let (z, mac) = self.fault_product(z, mac);
        crate::authenticated::AuthenticatedShare::new(z, mac)
    }

    /// sq-ka8m — a degree-`t` AUTHENTICATED sharing of a PUBLIC constant
    /// `c`: value sharing `[c]` (the trivial constant sharing on `x = 1..=n`) paired
    /// with the MAC `[α·c]` (= `c·[α]` via `crate::authenticated::MacKey::scaled_constant_mac`).
    /// This is the authenticated analogue of `const_sharing` — it lets the
    /// comparison chain seed its `[0]`/`[1]` accumulators (`gt`, `eq`) as authenticated
    /// values so the WHOLE chain is MAC-carried. `α·c` is the MAC of a PUBLIC value
    /// (no secret leaks); the constant sharing is degree-`0 ⊆ t`, consistent with the
    /// degree-`t` MAC. `[OPUS-4.8]`
    pub fn auth_const_sharing(&self, c: Fp) -> crate::authenticated::AuthenticatedShare {
        let value: Vec<Share> = (1..=self.source.party_set().0 as u64)
            .map(|x| Share { x, y: c })
            .collect();
        let mac = self.key.scaled_constant_mac(c);
        crate::authenticated::AuthenticatedShare::new(value, mac)
            .expect("const value sharing and scaled-constant MAC share the canonical party points")
    }

    /// [OPUS-4.8] sq-6fv7 — **authenticate an EXISTING degree-`t` value sharing**
    /// `[v]` into `[[v]] = ([v], [α·v])` under this session's key, WITHOUT
    /// reconstructing `v`. This is the entry the IT-MAC (tamper-evident)
    /// [`disclose_threshold_verdict`](crate::compare::disclose_threshold_verdict)
    /// path needs: the federation hands it a plain Shamir sharing of an aggregate
    /// (e.g. the cumulative SUM from [`ShamirBackend::run_secure`]), and to carry it
    /// through the MAC-checked decompose+compare chain it must first gain a MAC.
    ///
    /// The MAC `[α·v] = reduce([α]·[v])` is computed by ONE BGW mult-then-reduce
    /// over the SECRET-shared `[α]` and the input `[v]` — the SAME shape as the MAC
    /// half of [`Self::auth_mul`] — so `α·v` is never reconstructed and `[α]` is
    /// never opened. The value sharing `[v]` is reused VERBATIM (the caller's
    /// sharing, not re-dealt). The MAC reduction is itself covered by the later
    /// batched check: a deviating party that re-shares `[α·v] + δ` here leaves
    /// `m − α·v = δ ≠ 0`, exactly as a tampered `auth_mul` MAC reduce does.
    ///
    /// What gets authenticated is the value the honest parties' shares define **now**.
    /// Any deviation in the protocol that produced `[v]` is outside this session.
    pub fn authenticate_existing(
        &mut self,
        value_shares: &[Share],
    ) -> Result<crate::authenticated::AuthenticatedShare, MpcError> {
        // [α·v] = reduce([α] · [v]): degree-2t product of the session's secret-shared
        // MAC key and the value, then BGW-reduce back to degree t. No reconstruction
        // of v, no opening of α — and the next batched check covers the reduction.
        let mac_2t = mul_shares_raw(self.key.alpha_shares(), value_shares)?;
        let [mac] = self.step(|session| session.source.reduce([mac_2t]))?;
        crate::authenticated::AuthenticatedShare::new(value_shares.to_vec(), mac)
    }

    // [OPUS-4.8] sq-m4zi/sq-e7ma — `dealer_mut()` (sq-6fv7) was removed: the malicious
    // disclose path's range proof no longer borrows the bare dealer to run the
    // SEMI-HONEST `verify_sum_in_range`. It now runs the MAC-checked
    // `auth_disclose::auth_verify_sum_in_range` over AUTHENTICATED shares, which uses
    // only the existing session API (`auth_mul` / `mac_check` / `authenticated_share`).

    /// **Verify, then open, then return** (design §2.5). Check every multiplication
    /// operand recorded since the last check together with `values`, and only if that
    /// passes open `values` and return them, positionally aligned with the input.
    ///
    /// ## The check
    ///
    /// Let `v_j`, `m_j` range over the values and MACs of the recorded operands followed by
    /// `values`. An honest run has `m_j = α·v_j` for all of them.
    ///
    /// 1. Take a fresh authenticated random mask `[[ρ]]`.
    /// 2. Agree on public random `χ_j` with a commit-then-reveal coin toss (the
    ///    crate-private `coin` module). The shares are fixed before the coin exists.
    /// 3. Open `W = Σ_j χ_j·v_j + ρ`. The mask makes `W` uniform, so this reveals nothing
    ///    about the `v_j`, most of which are secret intermediates.
    /// 4. Form `[σ] = Σ_j χ_j·[m_j] + [m_ρ] − W·[α]` locally. It is
    ///    `Σ_j χ_j·(m_j − α·v_j)`, so `0` in an honest run.
    /// 5. Open `s·σ` and abort with [`MpcError::MacCheckFailed`] unless it is zero.
    ///    The fresh mask `s` hides `σ`. A dealer draws it uniformly from the nonzero field
    ///    elements. Without a dealer the parties draw it uniformly from the whole field.
    ///
    /// Every open here is strict ([`crate::robust::reconstruct_strict`]): any share off the
    /// degree-`t` polynomial aborts. The error-correcting open is not usable for this. At
    /// `n = 2t + 1`, `t ≥ 2`, `t` coordinated wrong shares can steer it to a value of the
    /// adversary's choice, and steering `W` cancels a deviation in the `v_j`.
    ///
    /// `α` is never opened, so the session stays usable after a passing check. (Chida et
    /// al., CRYPTO'18, open the key at this point and can therefore check only once.) A
    /// check that does not pass kills the session: every later multiplication, check or
    /// open returns an error, so no caller can retry past an abort.
    ///
    /// ## What it guarantees, and in which model
    ///
    /// Both versions assume at most `t` static corruptions, `n ≥ 2t + 1` and authenticated
    /// broadcast. [`ShamirDealer`] is trusted with the inputs, masks, key and re-sharings.
    /// Without a dealer, [`crate::joint_mac`] describes how the parties make these sharings
    /// and which channels they need. In either model a corrupted party can add a shift
    /// independent of the secrets to each reduced product (Genkin et al., STOC'14).
    ///
    /// - **A deviation in any gate whose output reaches an opened value, or a wrong share at
    ///   either open of the check, aborts before any of `values` is opened**, except with
    ///   probability at most `3/p` per check, about `2^-59` (below).
    /// - **A wrong share at the final open of `values` always aborts too, and nothing is
    ///   returned.** But that abort comes during the open: a corrupted party that waits for
    ///   the honest shares has already learned the values, and the honest parties get
    ///   nothing. Security with abort allows this; it is not fairness.
    ///
    /// The `3/p` bound holds in both models. A wrong value and MAC agree by chance with
    /// probability at most `1/p` (a guess at `α`). Otherwise the random combination cancels
    /// a nonzero error with probability at most `q = 1/p + 2^-128`, allowing for reduction
    /// of a 128-bit challenge modulo `p`. For nonzero `σ`, a shift in the last reduction
    /// cancels `s·σ` with probability at most `1/(p−1)` with a dealer and `1/p` without one.
    /// The latter includes `s = 0`. Together these give at most
    /// `1/p + (1 − 1/p)·(q + 1/(p−1)) ≤ 3/p`.
    ///
    /// This is a selective abort, not guaranteed output delivery, and the construction has
    /// not been externally reviewed (sq-qhy4). A dealer that deviates, or that shows `α` to a
    /// corrupted party, is outside the model.
    ///
    /// ## What it does not cover
    ///
    /// - Opening a sharing any other way: reconstructing
    ///   [`crate::authenticated::AuthenticatedShare::value_shares`] directly skips both the
    ///   check and the strict open.
    /// - A gate output that leaves the session unopened. Put it in `values`, or run
    ///   [`Self::mac_check`] over it, before relying on it.
    ///
    /// ## Cost
    ///
    /// One coin toss, two masked opens and one reduce per **call**, however many gates and
    /// values it covers (design §5), then the opens of `values`. Batch opens that do not
    /// depend on each other into one call.
    pub fn mac_check_and_open(
        &mut self,
        values: &[crate::authenticated::AuthenticatedShare],
    ) -> Result<Vec<Fp>, MpcError> {
        self.mac_check(values)?;
        // A party that lies only now is still caught, because the strict open rejects its
        // share. That is an abort too, so it kills the session; otherwise the caller could
        // just open again.
        let opened: Result<Vec<Fp>, MpcError> = values
            .iter()
            .map(|v| self.open_strict(OpenSite::Value, v.value_shares()))
            .collect();
        self.aborted = opened.is_err();
        #[cfg(test)]
        if let (Ok(opened), Some(check)) = (&opened, self.transcript.last_mut()) {
            check.opened = opened.len();
        }
        opened
    }

    /// Run [`Self::mac_check`] over the recorded operands if more than `limit` are waiting.
    ///
    /// The operands stay in memory until a check covers them, so a protocol with many
    /// multiplications calls this in its loop to keep that memory bounded. It opens none of
    /// the protocol's values.
    pub(crate) fn mac_check_when_pending_exceeds(&mut self, limit: usize) -> Result<(), MpcError> {
        if self.pending.len() > limit {
            self.mac_check(&[])?;
        }
        Ok(())
    }

    /// `count` authenticated sharings of fresh random values that no party knows, for masking
    /// zero tests and for making random bits.
    ///
    /// A dealer never deals zero. Joint randomness is uniform over the whole field, so each
    /// mask is zero with probability `1/p`, whatever the corrupted parties do
    /// ([`crate::joint_mac`]).
    pub(crate) fn authenticated_masks(
        &mut self,
        count: usize,
    ) -> Result<Vec<crate::authenticated::AuthenticatedShare>, MpcError> {
        let pairs = self.step(|session| {
            session
                .source
                .share_masks(&session.alpha, &session.key, count)
        })?;
        pairs
            .into_iter()
            .map(|(value, mac)| self.admit(value, mac))
            .collect()
    }

    /// Permute `rows` by a secret uniform permutation and refresh every sharing in them, the
    /// MAC sharings included. All rows have the same length.
    ///
    /// A share changed during or after the shuffle is caught by the next check that covers the
    /// row, because each value has its MAC. Whether the output is a permutation of the input
    /// is another matter. With a dealer it is the dealer who permutes, and the MACs do not
    /// show that it did. Without one the shuffle is a sequence of gates, and a check that
    /// covers the gates covers it ([`crate::joint_mac`]).
    pub(crate) fn shuffle_rows(
        &mut self,
        rows: Vec<Vec<crate::authenticated::AuthenticatedShare>>,
    ) -> Result<Vec<Vec<crate::authenticated::AuthenticatedShare>>, MpcError> {
        self.refuse_if_aborted()?;
        S::shuffle_rows(self, rows)
    }

    /// **Test-only.** Apply [`Self::fault`] to a freshly made value sharing.
    #[cfg(test)]
    fn fault_share(&mut self, mut value: Vec<Share>) -> Vec<Share> {
        let index = self.shared;
        self.shared += 1;
        match self.fault {
            Some(Fault::ShiftShare(at, delta)) if at == index => add_constant(&value, delta),
            Some(Fault::ZeroShare(at)) if at == index => {
                let x = crate::robust::reconstruct_strict(&value, self.source.party_set().1)
                    .expect("a fresh sharing is consistent");
                add_constant(&value, x.neg())
            }
            Some(Fault::InconsistentShare(at)) if at == index => {
                value[0].y = value[0].y.add(Fp::one());
                value
            }
            _ => value,
        }
    }

    /// **Test-only.** Apply [`Self::fault`] to the two reduced products of a gate.
    #[cfg(test)]
    fn fault_product(&mut self, z: Vec<Share>, mac: Vec<Share>) -> (Vec<Share>, Vec<Share>) {
        let index = self.multiplied;
        self.multiplied += 1;
        match self.fault {
            Some(Fault::ShiftProduct(at, dv, dm)) if at == index => {
                (add_constant(&z, dv), add_constant(&mac, dm))
            }
            _ => (z, mac),
        }
    }

    /// The check of [`Self::mac_check_and_open`] without the opens: verify every recorded
    /// multiplication operand and `values`, and open none of them.
    ///
    /// Use it for values that must be known good but stay secret, such as outputs handed to
    /// another protocol. `mac_check(&[])` verifies just the recorded operands; it is free
    /// when there are none.
    pub fn mac_check(
        &mut self,
        values: &[crate::authenticated::AuthenticatedShare],
    ) -> Result<(), MpcError> {
        self.refuse_if_aborted()?;
        let operands = std::mem::take(&mut self.pending);
        if operands.is_empty() && values.is_empty() {
            return Ok(());
        }
        // Any early return below leaves the session dead.
        self.aborted = true;
        self.verify_batch(&operands, values)?;
        self.aborted = false;
        Ok(())
    }

    /// Steps 1 to 5 of [`Self::mac_check_and_open`].
    fn verify_batch(
        &mut self,
        operands: &[crate::authenticated::AuthenticatedShare],
        values: &[crate::authenticated::AuthenticatedShare],
    ) -> Result<(), MpcError> {
        let (n, t) = self.source.party_set();

        // 1. The one-time mask for W. Its MAC has to be fixed before the coin is tossed: an
        //    error put into it later could be chosen to cancel the errors in the batch.
        let (rho, rho_mac) = self.source.share_check_mask(&self.alpha, &self.key)?;
        let auth_rho = self.admit(rho, rho_mac)?;

        // 2. The public coin, tossed only now that every share under check is fixed.
        let context = crate::coin::CoinContext {
            parties: n,
            threshold: t,
            check_index: self.checks,
            batch_len: operands.len() + values.len(),
        };
        self.checks += 1;
        let chis = self.source.toss_coin(context)?.coefficients();

        // 3. W = Σ χ_j·v_j + ρ, and the matching combination of MACs.
        let mut masked = auth_rho.value_shares().to_vec();
        let mut macs = auth_rho.mac_shares().to_vec();
        for (chi, av) in chis.iter().zip(operands.iter().chain(values)) {
            masked = add_shares(&masked, &scale(av.value_shares(), *chi))?;
            macs = add_shares(&macs, &scale(av.mac_shares(), *chi))?;
        }
        let w = self.open_strict(OpenSite::MaskedCombination, &masked)?;

        // 4. [σ] = Σ χ_j·[m_j] + [m_ρ] − W·[α].
        let sigma = sub_shares(&macs, &scale(self.key.alpha_shares(), w))?;

        // 5. Open s·σ, never σ itself.
        let s_shares = self.source.share_sigma_mask()?;
        let [masked_sigma] = self.source.reduce([mul_shares_raw(&s_shares, &sigma)?])?;
        let masked_sigma = self.open_strict(OpenSite::MaskedSigma, &masked_sigma)?;
        #[cfg(test)]
        self.transcript.push(CheckTranscript {
            check_index: context.check_index,
            chis,
            masked_combination: w,
            masked_sigma,
            values: values.len(),
            opened: 0,
        });
        if masked_sigma != Fp::zero() {
            return Err(MpcError::MacCheckFailed {
                // Sizes and public parameters only: no opened quantity.
                detail: format!(
                    "batched IT-MAC check over {} multiplication operand(s) and {} value(s) \
                     opened a non-zero masked σ: a value, a MAC or a degree-reduce re-sharing on the authenticated \
                     path was tampered with (n = {n}, t = {t}); none of these \
                     values was opened and the session is dead",
                    operands.len(),
                    values.len()
                ),
            });
        }
        Ok(())
    }

    /// Open a degree-`t` sharing, aborting on any inconsistent share. `site` only tells the
    /// tests which open this is, so they can make parties lie at exactly that one.
    fn open_strict(&self, site: OpenSite, shares: &[Share]) -> Result<Fp, MpcError> {
        #[cfg(test)]
        let lied = match self.lie {
            Some((at, lie)) if at == site => lie(shares),
            _ => shares.to_vec(),
        };
        #[cfg(test)]
        let shares = &lied[..];
        #[cfg(not(test))]
        let _ = site;
        crate::robust::reconstruct_strict(shares, self.source.party_set().1)
    }

    /// The session's source.
    pub(crate) fn source(&mut self) -> &mut S {
        self.source
    }

    /// End the session: a caller found a deviation in a value that was opened.
    pub(crate) fn abort(&mut self) {
        self.aborted = true;
    }

    /// An aborted session does nothing more.
    fn refuse_if_aborted(&self) -> Result<(), MpcError> {
        if self.aborted {
            return Err(MpcError::Protocol(
                "this MAC session aborted on an earlier step; start a new session with a \
                 fresh key and fresh sharings"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// **Test-only.** How many `σ` opens this session has spent on batched MAC-checks
    /// — one per check that had anything to verify, regardless of the batch size. It exists so the amortisation acceptance (a single batched
    /// check covers `|L|·|R|` equality opens) is MEASURED against the real code path
    /// rather than asserted in prose.
    #[cfg(test)]
    pub(crate) fn sigma_opens_for_test(&self) -> u64 {
        self.transcript.len() as u64
    }

    /// **Test-only.** For each check so far, how many of the caller's values it covered and
    /// how many it then opened. An open that skips the check, or a check that leaves out the
    /// value about to be opened, shows up as a missing or zero entry.
    #[cfg(test)]
    pub(crate) fn values_checked_and_opened_for_test(&self) -> Vec<(usize, usize)> {
        self.transcript
            .iter()
            .map(|check| (check.values, check.opened))
            .collect()
    }

    /// **Test-only.** What the most recent batched check made public.
    #[cfg(test)]
    pub(crate) fn last_check_for_test(&self) -> &CheckTranscript {
        self.transcript.last().expect("a batched check has run")
    }

    /// **Test-only.** The raw `[α]` shares, so the independence test (acceptance
    /// (3)) can exhibit a second key `α'` consistent with any `t` of them. NOT in
    /// the public API (the production [`crate::authenticated::MacKey`] never
    /// surfaces its shares for reconstruction).
    #[cfg(test)]
    pub(crate) fn alpha_shares_for_test(&self) -> Vec<Share> {
        self.key.shares_for_test()
    }
}

/// What only a session with a trusted dealer offers.
impl MacSession<'_> {
    /// Produce an **authenticated sharing** `[[x]] = ([x], [α·x])` of `x` under
    /// this session's key (design §2.2). Draws TWO fresh degree-`t` masking
    /// polynomials (one for `[x]`, one for `[α·x]`) from the dealer's RNG, so any
    /// `≤ t` parties' views of EITHER sharing are independent of the secret.
    /// `[OPUS-4.8]`
    ///
    /// Only a session with a dealer has this method, because only there it cannot fail. See
    /// [`Self::share_inputs`] for the general one.
    pub fn authenticated_share(&mut self, x: Fp) -> crate::authenticated::AuthenticatedShare {
        let (value, mac) = self.source.authenticated_pair(self.alpha, x);
        // value and mac are both n-party canonical sharings (x = 1..=n), so the
        // point-alignment invariant in `AuthenticatedShare::new` always holds.
        self.admit(value, mac)
            .expect("share() emits matched canonical party points for value and MAC")
    }

    /// [OPUS-4.8] sq-dwb5 — **batched / vector AUTHENTICATED sharing.** Produce one
    /// [`crate::authenticated::AuthenticatedShare`] `[[values[i]]] = ([values[i]],
    /// [α·values[i]])` per element, ALL under THIS session's single MAC key `α`.
    /// The returned vector is *positionally* row-bound: index `i` is the
    /// authenticated sharing of `values[i]` (see
    /// [`crate::batched::BatchedAuthShares`]).
    ///
    /// Every element draws TWO fresh independent degree-`t` masking polynomials
    /// (value + MAC), so any `≤ t` parties' views of the whole batch are jointly
    /// independent of all the values AND of `α`. Sharing the WHOLE batch under one
    /// `α` is exactly what makes the later batched MAC-check (sq-km34.4) able to
    /// authenticate a vector with a single random linear combination — the
    /// vectorised analogue of the single-scalar MAC. `α` is never reconstructed.
    pub fn authenticated_share_batch(
        &mut self,
        values: &[Fp],
    ) -> Vec<crate::authenticated::AuthenticatedShare> {
        values
            .iter()
            .map(|&v| self.authenticated_share(v))
            .collect()
    }

    /// [OPUS-4.8] sq-81gd — **test-only `auth_mul` whose VALUE degree-reduce is
    /// tampered INSIDE the re-sharing step (the genuine Hole-2 deviation), with a
    /// SOUND-vs-UNSOUND toggle for how the MAC is carried.** This is the harness the
    /// production tamper helpers cannot express: it lets the regression test inject
    /// `δ` into the BGW re-sharing of the VALUE product
    /// ([`ShamirDealer::degree_reduce_tamper_inside_reshare_for_test`], so `[z]` is a
    /// *perfectly consistent* degree-`t` sharing of `z + λ·δ`, undetectable by RS),
    /// then compute the output MAC by one of two routes:
    ///
    /// - **`MacCarry::SoundIndependentReduce`** — the PRODUCTION route: `[α·z] =
    ///   reduce([α·x]·[y])`, an INDEPENDENT reduce over the input MAC `[α·x]` that
    ///   never saw `δ`. The MAC therefore holds the TRUE `α·z`, so `σ = α·z −
    ///   (z+λδ)·α = −λδ·α ≠ 0` and [`Self::mac_check`] ABORTS.
    /// - **`MacCarry::UnsoundFromValueTimesAlpha`** — the REJECTED route the design
    ///   doc warns against: `[α·z] = reduce([z]·[α])` from the JUST-REDUCED (tampered)
    ///   value times `[α]`. The MAC then tracks the tampered `z + λδ`, so `σ = 0` and
    ///   [`Self::mac_check`] PASSES — a SILENT WRONG result.
    ///
    /// The two routes diverging on the SAME in-reduce tamper is exactly what the
    /// current harness cannot show (a post-hoc value tamper happens AFTER the unsound
    /// `[z]·[α]` recompute too, so even the unsound design would catch it). `[OPUS-4.8]`
    #[cfg(test)]
    pub(crate) fn auth_mul_with_value_reduce_tamper_for_test(
        &mut self,
        x: &crate::authenticated::AuthenticatedShare,
        y: &crate::authenticated::AuthenticatedShare,
        reshare_party: usize,
        delta: Fp,
        mac_carry: MacCarry,
    ) -> Result<crate::authenticated::AuthenticatedShare, MpcError> {
        // 1. VALUE product reduced with a δ injected INSIDE the re-sharing: [z] is a
        //    consistent degree-t sharing of (true z) + λ_{reshare_party}·δ.
        let z_2t = mul_shares_raw(x.value_shares(), y.value_shares())?;
        let mut secret_shift = Fp::zero();
        let z = self.source.degree_reduce_tamper_inside_reshare_for_test(
            &z_2t,
            reshare_party,
            delta,
            &mut secret_shift,
        )?;

        let mac = match mac_carry {
            // SOUND: independent reduce of [α·x]·[y]; never saw δ → holds true α·z.
            MacCarry::SoundIndependentReduce => {
                let mac_2t = mul_shares_raw(x.mac_shares(), y.value_shares())?;
                self.source.degree_reduce(&mac_2t)?
            }
            // UNSOUND: [α·z] = reduce([z]·[α]) — tracks whatever (tampered) z carried.
            MacCarry::UnsoundFromValueTimesAlpha => {
                let mac_2t = mul_shares_raw(&z, self.key.alpha_shares())?;
                self.source.degree_reduce(&mac_2t)?
            }
        };
        crate::authenticated::AuthenticatedShare::new(z, mac)
    }

    /// [SONNET-4.6] **test-only `auth_mul` that injects an in-re-sharing deviation into
    /// BOTH degree-reduces at once** — the COORDINATED Hole-2 attack the design's
    /// adversary model allows (up to `t` corrupted parties may deviate in both reduces
    /// of the same multiplication, choosing the two deviations jointly).
    ///
    /// [`Self::auth_mul_with_value_reduce_tamper_for_test`] only deviates in the VALUE
    /// reduce, so on its own it does not exercise the design's claim that the MAC reduce
    /// is covered too, nor the joint case. This helper takes an independent `δ` for each
    /// reduce (either may be zero) and otherwise runs the PRODUCTION sound carry
    /// (`[α·z] = reduce([α·x]·[y])` over the input MAC).
    ///
    /// With net secret shifts `δ_v` (value) and `δ_m` (MAC), the pair the adversary lands
    /// on is `(z + δ_v, α·z + δ_m)`, so the §2.5 check computes
    /// `σ = δ_m − α·δ_v`, which is zero only if `δ_m = α·δ_v` — i.e. only by guessing the
    /// secret `α` (probability `1/p`). `#[cfg(test)]`; NOT on any production path. It does
    /// not record its operands, so a check after it sees only what a later
    /// [`Self::auth_mul`] or the caller hands over.
    #[cfg(test)]
    pub(crate) fn auth_mul_with_both_reduces_tampered_for_test(
        &mut self,
        x: &crate::authenticated::AuthenticatedShare,
        y: &crate::authenticated::AuthenticatedShare,
        reshare_party: usize,
        value_delta: Fp,
        mac_delta: Fp,
    ) -> Result<crate::authenticated::AuthenticatedShare, MpcError> {
        let mut scratch = Fp::zero();
        // VALUE: [z] = reduce([x]·[y]) with δ_v injected inside the re-sharing.
        let z_2t = mul_shares_raw(x.value_shares(), y.value_shares())?;
        let z = self.source.degree_reduce_tamper_inside_reshare_for_test(
            &z_2t,
            reshare_party,
            value_delta,
            &mut scratch,
        )?;
        // MAC: the PRODUCTION independent carry [α·z] = reduce([α·x]·[y]), with δ_m
        // injected inside ITS re-sharing. Different input shares from the value reduce —
        // that independence is the property under test.
        let mac_2t = mul_shares_raw(x.mac_shares(), y.value_shares())?;
        let mac = self.source.degree_reduce_tamper_inside_reshare_for_test(
            &mac_2t,
            reshare_party,
            mac_delta,
            &mut scratch,
        )?;
        crate::authenticated::AuthenticatedShare::new(z, mac)
    }

    /// **Test-only.** The cleartext session MAC key `α`, so tests can verify the
    /// MAC relation `reconstruct([α·x]) == α·x`. NOT part of the public API — the
    /// `cfg` gate guarantees production code physically cannot read `α` (acceptance
    /// (2): no `α`-opening path in normal builds).
    #[cfg(test)]
    pub(crate) fn alpha_for_test(&self) -> Fp {
        self.alpha
    }
}

/// The trusted dealer as a source: it draws everything itself, knows `α`, and shares on behalf
/// of every owner.
impl MacSource for ShamirDealer {
    type KnownKey = Fp;
    const OWNERS_ARE_TRUSTED: bool = true;

    fn party_set(&self) -> (usize, usize) {
        (self.n, self.t)
    }

    fn share_mac_key(&mut self) -> Result<(Fp, ShareVec), MpcError> {
        let alpha = self.rng.next_fp();
        Ok((alpha, self.share(alpha)))
    }

    fn share_inputs(
        &mut self,
        alpha: &Fp,
        _key: &crate::authenticated::MacKey,
        _owner: Option<u64>,
        values: &[Fp],
    ) -> Result<Vec<(ShareVec, ShareVec)>, MpcError> {
        Ok(values
            .iter()
            .map(|&x| self.authenticated_pair(*alpha, x))
            .collect())
    }

    fn share_masks(
        &mut self,
        alpha: &Fp,
        _key: &crate::authenticated::MacKey,
        count: usize,
    ) -> Result<Vec<(ShareVec, ShareVec)>, MpcError> {
        Ok((0..count)
            .map(|_| {
                let r = self.draw_nonzero_fp();
                self.authenticated_pair(*alpha, r)
            })
            .collect())
    }

    fn share_check_mask(
        &mut self,
        alpha: &Fp,
        _key: &crate::authenticated::MacKey,
    ) -> Result<(ShareVec, ShareVec), MpcError> {
        let rho = self.draw_fp();
        Ok(self.authenticated_pair(*alpha, rho))
    }

    fn share_sigma_mask(&mut self) -> Result<ShareVec, MpcError> {
        let s = self.draw_nonzero_fp();
        Ok(self.share(s))
    }

    fn reduce<const K: usize>(
        &mut self,
        products: [ShareVec; K],
    ) -> Result<[ShareVec; K], MpcError> {
        let mut reduced = products;
        for product in &mut reduced {
            *product = self.degree_reduce(product)?;
        }
        Ok(reduced)
    }

    fn toss_coin(
        &mut self,
        context: crate::coin::CoinContext,
    ) -> Result<crate::coin::Challenge, MpcError> {
        crate::coin::toss(context, self.rng.as_mut())
    }

    fn shuffle_rows(
        session: &mut MacSession<'_, Self>,
        rows: Vec<Vec<crate::authenticated::AuthenticatedShare>>,
    ) -> Result<Vec<Vec<crate::authenticated::AuthenticatedShare>>, MpcError> {
        let n = session.source.parties();
        let column = rows
            .iter()
            .map(|row| {
                row.iter()
                    .flat_map(|x| x.value_shares().iter().chain(x.mac_shares()).cloned())
                    .collect()
            })
            .collect();
        // The shuffle refuses a row whose shares are inconsistent. That is an abort too.
        let (shuffled, _cost) = session.step(|session| {
            crate::randomness::checked_oblivious_shuffle(&mut *session.source, column)
        })?;
        shuffled
            .iter()
            .map(|entry| {
                entry
                    .chunks(2 * n)
                    .map(|pair| {
                        let (value, mac) = pair.split_at(n);
                        crate::authenticated::AuthenticatedShare::new(value.to_vec(), mac.to_vec())
                    })
                    .collect()
            })
            .collect()
    }
}

/// Evaluate a polynomial (coeffs low-to-high) at `x` by Horner's method.
pub(crate) fn eval_poly(coeffs: &[Fp], x: Fp) -> Fp {
    let mut acc = Fp::zero();
    for &c in coeffs.iter().rev() {
        acc = acc.mul(x).add(c);
    }
    acc
}

/// The public **Lagrange-at-0 recombination weights** `λ_i` for evaluation points
/// `xs`: the unique scalars with `P(0) = Σ_i λ_i · P(x_i)` for any polynomial `P`
/// of degree `< xs.len()` sampled at `xs`. `λ_i = Π_{j≠i} (0 − x_j)/(x_i − x_j)`.
///
/// This is the SAME basis-weight computation as Lagrange interpolation at zero,
/// factored out so [`ShamirDealer::degree_reduce`] can reuse it as a FIXED public
/// linear map (sq-dvuc). The points must be distinct and nonzero; the caller
/// guarantees this (party indices are `1..=n`). RNG-free / public. `[OPUS-4.8]`
pub(crate) fn lagrange_zero_weights(xs: &[u64]) -> Vec<Fp> {
    lagrange_weights_at(xs, Fp::zero())
}

/// [`lagrange_zero_weights`] at an arbitrary target `z`: the public scalars `λ_i`
/// with `P(z) = Σ_i λ_i · P(x_i)` for any polynomial `P` of degree `< xs.len()`
/// sampled at `xs`. `λ_i = Π_{j≠i} (z − x_j)/(x_i − x_j)`.
///
/// `z = 0` recovers the recombination weights; a `z` outside `xs` is how a caller
/// EXTRAPOLATES the interpolant of `xs` to another point — which is what
/// [`crate::prss::PrssRandomness`]'s degree check does to decide whether the
/// remaining party points lie on the degree-`t` polynomial the first `t+1` define.
/// The points must be distinct (party indices are `1..=n`); nonzero is required
/// only for the `z = 0` use. RNG-free / public.
pub(crate) fn lagrange_weights_at(xs: &[u64], z: Fp) -> Vec<Fp> {
    xs.iter()
        .enumerate()
        .map(|(i, &xi_raw)| {
            let xi = Fp::new(xi_raw);
            let mut num = Fp::one();
            let mut den = Fp::one();
            for (j, &xj_raw) in xs.iter().enumerate() {
                if i == j {
                    continue;
                }
                let xj = Fp::new(xj_raw);
                num = num.mul(z.sub(xj)); // (z − x_j)
                den = den.mul(xi.sub(xj)); // (x_i − x_j)
            }
            num.mul(den.inv())
        })
        .collect()
}

/// Lagrange-interpolate the shares' polynomial and evaluate it at `x = 0` (the
/// secret). Requires `>= t+1` distinct points.
///
/// This is the unchecked RS-decode-under-no-errors primitive — it does NOT
/// detect tampering. Every PRODUCTION reconstruction path now routes through the
/// consistency-checked / robust entry point [`crate::robust::reconstruct_robust`]
/// (wired into [`ShamirBackend::reconstruct`] AND, since WI-2 / sq-7q9i, into the
/// degree-`2t` [`reconstruct_degree`] open). This unchecked Lagrange-at-0 helper
/// therefore has NO production caller left; it is kept `#[cfg(test)]` purely as
/// the differential REFERENCE the adversarial suite compares the robust path
/// against (robust-vs-robust would be vacuous — see `robust.rs` tests).
#[cfg(test)]
pub(crate) fn reconstruct_at_zero(shares: &[Share], t: usize) -> Result<Fp, MpcError> {
    if shares.len() < t + 1 {
        return Err(MpcError::Protocol(format!(
            "Shamir reconstruction needs >= {} shares, got {}",
            t + 1,
            shares.len()
        )));
    }
    // Lagrange at 0: sum_i y_i * prod_{j != i} (0 - x_j)/(x_i - x_j).
    let mut secret = Fp::zero();
    for (i, si) in shares.iter().enumerate() {
        let xi = Fp::new(si.x);
        let mut num = Fp::one();
        let mut den = Fp::one();
        for (j, sj) in shares.iter().enumerate() {
            if i == j {
                continue;
            }
            let xj = Fp::new(sj.x);
            num = num.mul(xj.neg()); // (0 - x_j)
            den = den.mul(xi.sub(xj)); // (x_i - x_j)
        }
        secret = secret.add(si.y.mul(num.mul(den.inv())));
    }
    Ok(secret)
}

/// Add two share-vectors component-wise (parties at the same `x` add their
/// shares). This is the **local, non-interactive** linear operation that makes
/// the cumulative-sum aggregate free under Shamir: `Share(a) + Share(b)` is a
/// valid sharing of `a + b` on the SAME points, with no communication. Both
/// inputs must be sharings on the identical party-point set.
pub fn add_shares(a: &[Share], b: &[Share]) -> Result<Vec<Share>, MpcError> {
    if a.len() != b.len() {
        return Err(MpcError::Protocol(
            "add_shares: share vectors differ in length (different party sets)".into(),
        ));
    }
    a.iter()
        .zip(b.iter())
        .map(|(sa, sb)| {
            if sa.x != sb.x {
                return Err(MpcError::Protocol(
                    "add_shares: shares are on different evaluation points".into(),
                ));
            }
            Ok(Share {
                x: sa.x,
                y: sa.y.add(sb.y),
            })
        })
        .collect()
}

/// Add a public field constant to a sharing (local, non-interactive). Adding `c`
/// to every share replaces `f(x)` by `f(x) + c`, whose value at `x = 0` is
/// `secret + c`, still a valid degree-`t` sharing.
pub fn add_constant(a: &[Share], c: Fp) -> Vec<Share> {
    a.iter()
        .map(|s| Share {
            x: s.x,
            y: s.y.add(c),
        })
        .collect()
}

/// Multiply a sharing by a public field constant (local, non-interactive): scale
/// every share. `c * f(x)` interpolates to `c * secret` at `x = 0` and stays
/// degree `t`.
pub fn scale(a: &[Share], c: Fp) -> Vec<Share> {
    a.iter()
        .map(|s| Share {
            x: s.x,
            y: s.y.mul(c),
        })
        .collect()
}

/// Subtract two sharings component-wise (local). `Share(a) - Share(b)` is a
/// valid degree-`t` sharing of `a - b`.
pub fn sub_shares(a: &[Share], b: &[Share]) -> Result<Vec<Share>, MpcError> {
    if a.len() != b.len() {
        return Err(MpcError::Protocol("sub_shares: length mismatch".into()));
    }
    a.iter()
        .zip(b.iter())
        .map(|(sa, sb)| {
            if sa.x != sb.x {
                return Err(MpcError::Protocol("sub_shares: point mismatch".into()));
            }
            Ok(Share {
                x: sa.x,
                y: sa.y.sub(sb.y),
            })
        })
        .collect()
}

/// **Local share-products before degree reduction.** Multiplying two degree-`t`
/// sharings component-wise yields, at each party point, `f(x)·g(x)` — a sharing
/// of `a·b` but on a polynomial of degree `2t`. Reconstructing it therefore
/// needs `2t+1` points (honest-majority gives `2t+1 <= n`).
///
/// **Do not open the result as it is.** The polynomial is a product of the two secret
/// polynomials, so all its shares together show more than `a·b`. To open a product (the
/// equality test does), use [`open_product`].
///
/// To CHAIN multiplications (`a·b·c`, secure comparison/threshold, conjunctive
/// hidden-pattern joins) the degree-`2t` product must be brought back to degree
/// `t` first: feed the result of `mul_shares_raw` into
/// [`ShamirDealer::degree_reduce`] (the BGW reshare-and-recombine round, sq-dvuc)
/// before the next multiplication.
///
/// HONESTY: the round/degree cost is real and stated — one multiplication is one
/// interaction round and consumes the `n >= 2t+1` headroom; the degree-reduction
/// round (sq-dvuc) is a SECOND (simulated) round that restores degree `t` so the
/// next product fits, under the SAME honest-majority / semi-honest model.
pub fn mul_shares_raw(a: &[Share], b: &[Share]) -> Result<Vec<Share>, MpcError> {
    if a.len() != b.len() {
        return Err(MpcError::Protocol("mul_shares_raw: length mismatch".into()));
    }
    a.iter()
        .zip(b.iter())
        .map(|(sa, sb)| {
            if sa.x != sb.x {
                return Err(MpcError::Protocol("mul_shares_raw: point mismatch".into()));
            }
            Ok(Share {
                x: sa.x,
                y: sa.y.mul(sb.y),
            })
        })
        .collect()
}

/// Reconstruct the secret of a sharing of a known polynomial `degree`, requiring
/// `degree + 1` points. Used to open the degree-`2t` product of the equality
/// test (`degree = 2t`).
///
/// **Consistency-checked / robust at degree `degree` (sq-7q9i, WI-2).** This
/// routes the open through [`crate::robust::reconstruct_robust`] at the GIVEN
/// `degree` — the SAME Reed–Solomon checker WI-1 wired into the degree-`t`
/// reconstruction, just instantiated at the product's degree. The codeword view
/// is identical: a sharing of a degree-`degree` polynomial at `n` distinct points
/// is an `[n, degree+1]` RS codeword, so the checker:
///
/// - `n == degree + 1` (**NO redundancy**) → plain Lagrange; tampering is
///   information-theoretically undetectable and is NOT claimed otherwise.
/// - `n > degree + 1` (**redundancy**) → Berlekamp–Welch: detect any tampering
///   and abort with [`MpcError::Tampered`], correcting up to
///   `e = ⌊(n − degree − 1)/2⌋` tampered shares first.
///
/// HONESTY (the degree-`2t` boundary; bead sq-7q9i / parent sq-uu0u): for the
/// equality/mult open `degree = 2t`, redundancy exists ONLY when `n > 2t + 1`.
/// The honest-majority constructor fixes `t = ⌊(n−1)/2⌋`, so `n = 2t + 1` for odd
/// `n` (e.g. n=3,5,7,9): there is **zero** RS redundancy at degree `2t` and
/// tampering one product share is undetectable — pinned by a boundary test. A
/// fix at `n = 2t + 1` needs an information-theoretic MAC, not RS redundancy;
/// [`crate::auth_join`] has the checked equality test. Even `n` (n=4,6,8) yields exactly one
/// redundant share at degree `2t` (`e_max = 0`), so tampering is DETECT-only
/// there; correction (`e_max ≥ 1`) at degree `2t` needs `n ≥ 2t + 3`.
pub fn reconstruct_degree(shares: &[Share], degree: usize) -> Result<Fp, MpcError> {
    // Same RS-consistency-checked entry point as ShamirBackend::reconstruct,
    // instantiated at the product's `degree` (here `2t`) rather than `t`. At
    // `n == degree+1` it falls back to plain Lagrange (no detection claim); with
    // redundancy it detects/corrects. See the doc above for the degree-2t bound.
    crate::robust::reconstruct_robust(shares, degree)
}

/// The Shamir `Share` representation surfaced through the trait. A holder's
/// private contribution is shared into one [`Share`] *per party*; we carry the
/// whole per-party vector as the trait's opaque `Share` so the rest of the crate
/// need not know the scheme's internals (see [`MpcBackend::Share`]).
pub type ShareVec = Vec<Share>;

impl MpcBackend for ShamirBackend {
    /// One trait-`Share` is the full per-party share-vector of a single secret.
    type Share = ShareVec;

    fn info(&self) -> BackendInfo {
        // [OPUS-4.8] sq-mq8q — the backend-level descriptor describes the PRIMARY
        // (degree-`t` linear-aggregate) reconstruction path. `BackendInfo::new`
        // derives the back-compat `trust_model` / `malicious_security` projection
        // from it, threading the degree-`t` RS correction budget `e` so the old
        // enum's `max_cheaters` stays faithful (this PRESERVES the exact prior
        // `info().malicious_security` value — `self.malicious_security()`). The
        // weaker degree-`2t` equality-open guarantee is NOT smuggled into the
        // backend-level bit; it is reported per-operator via `operator_security`.
        // Shamir shares are an [n, t+1] RS codeword, so `reconstruct` (degree `t`):
        //   - n == t+1 (NO redundancy)  → no detection possible → SemiHonestOnly.
        //   - n  > t+1, e == 0          → detect-and-abort       → Abort.
        //   - n  > t+1, e >= 1          → robust up to e cheaters → Robust{e}.
        // NB: with the honest-majority t = ⌊(n−1)/2⌋, every valid n >= 2 has
        // n > t+1, so the no-redundancy branch is UNREACHABLE for the aggregate
        // (it is real only for the degree-`2t` equality open / a stub backend).
        let e_t = self.rs_correction_budget(self.t).unwrap_or(0);
        BackendInfo::new(
            "shamir-honest-majority",
            self.operator_descriptor(OperatorClass::LinearAggregate),
            e_t,
        )
    }

    /// [OPUS-4.8] sq-mq8q — per-operator security: the degree-`t` aggregate is
    /// robust while the degree-`2t` equality open is semi-honest-only at
    /// `n = 2t+1`, so this reports each [`OperatorClass`] precisely rather than
    /// letting one backend-level bit lie. Delegates to [`Self::operator_descriptor`].
    fn operator_security(&self, operator: OperatorClass) -> SecurityDescriptor {
        self.operator_descriptor(operator)
    }

    /// Secret-share a holder's *private* contribution. For the cumulative-
    /// aggregate sub-case the holder's contribution is one private integer (its
    /// salary). We extract it from the holder's local single-row, single-column
    /// partial and share it across the `n` parties. The cleartext value NEVER
    /// leaves as cleartext — only its `n` shares do, and any `<= t` of them are
    /// independent of it.
    ///
    /// (The holder is queried for the private value via the SAME local-eval path
    /// as the disclosed flow — `evaluate_local` — but the value is shared rather
    /// than disclosed. The fragment must project exactly one integer-valued
    /// column in one row; otherwise it is a protocol error, not a guess.)
    ///
    /// An input above `⌊(p − 1) / n⌋` is refused, so the sum of one input per party
    /// cannot wrap the field. The refusal discloses that this holder's own input is
    /// above the bound, and never its value.
    ///
    /// The sharing is drawn through the [`DistributedRandomness`] seam
    /// ([`DistributedRandomness::vss_own_input`] on a fresh dealer); for the
    /// single-dealer simulation that is exactly the plain `share` it always was,
    /// so the shares are unchanged. It is UNCHECKED plain sharing, not VSS.
    fn share_private_input(&self, holder: &Holder) -> Result<Vec<Self::Share>, MpcError> {
        // Evaluate the holder's fragment FIRST, then mint the dealer: a fragment
        // that fails must not have opened a live masking-randomness session on the
        // way in. A fresh sharing requires fresh, INDEPENDENT randomness, so the
        // dealer is minted per input (production: a fresh OS-seeded CSPRNG —
        // sq-1vt) rather than cloning RNG state; the trait stays `&self`.
        let v = self.private_input_value(holder)?;
        self.share_values_through(&mut self.dealer(), &[Fp::new(v)])
    }

    /// [OPUS-4.8] sq-dwb5 — **batched / vector** secret-sharing of a holder's
    /// private contribution. The holder evaluates `fragment` (which MUST project
    /// exactly one integer-valued column) over its OWN data and we share EVERY row
    /// it returns — generalising [`Self::share_private_input`] (the single-row
    /// special case using the fixed `PRIVATE_SALARY_FRAGMENT`) to a column of
    /// values to be added, such as a salary vector. Join keys and commitments fill
    /// the whole field, so most of them exceed the input bound below: share those with
    /// [`ShamirDealer::share_batch`].
    ///
    /// **Row-binding (POSITIONAL, value-sorted).** The values are extracted and
    /// then sorted ascending (`extract_integer_vector` returns them in the
    /// holder's local row order; we sort here) so two holders running the same
    /// fragment produce batches whose index `i` refers to the same logical row
    /// position regardless of each holder's local row ordering — exactly the
    /// contract a per-row secure aggregate relies on. The cleartext
    /// values NEVER leave; only their `n·k` shares do, and any `≤ t` parties'
    /// shares of the whole batch are jointly independent of all the values.
    ///
    /// Every row has the same bound as [`Self::share_private_input`], so a per-row sum
    /// of one row per party cannot wrap either.
    ///
    /// One fresh dealer (fresh OS-seeded CSPRNG in production, sq-1vt) shares the
    /// whole batch, so every row gets an independent masking polynomial without
    /// reusing a keystream across rows. Each row is drawn through the
    /// [`DistributedRandomness`] seam ([`DistributedRandomness::vss_own_input`]),
    /// in row order — for the single-dealer simulation exactly the
    /// [`ShamirDealer::share_batch`] it always was, so the shares are unchanged.
    fn share_private_inputs(
        &self,
        holder: &Holder,
        fragment: &str,
    ) -> Result<Vec<Self::Share>, MpcError> {
        // Fragment first, dealer second — see [`Self::share_private_input`].
        let values = self.private_input_values(holder, fragment)?;
        self.share_values_through(&mut self.dealer(), &values)
    }

    /// Run the secure computation over the shared inputs. For the v1 aggregate
    /// this is the **cumulative sum** of the holders' private values: a pure
    /// linear function, so it is the local component-wise addition of the
    /// sharings ([`add_shares`]) — zero communication rounds, the honest-
    /// majority Shamir sweet spot. Returns the sharing of the sum.
    ///
    /// The sum is taken in the field. [`Self::share_private_input`] bounds its inputs so
    /// that up to `n` of them cannot wrap; a caller that adds more, or that shares values
    /// itself, must keep the true sum below `p`.
    fn run_secure(&self, shares: &[Self::Share]) -> Result<Vec<Self::Share>, MpcError> {
        if shares.is_empty() {
            return Err(MpcError::Protocol("run_secure: no shared inputs".into()));
        }
        let mut acc = shares[0].clone();
        for next in &shares[1..] {
            acc = add_shares(&acc, next)?;
        }
        Ok(vec![acc])
    }

    /// Reconstruct ONLY the disclosed output (the aggregate sum). Per convention
    /// #4 the disclosed value is the minimal answer; here we reconstruct the
    /// summed sharing to a single integer and surface it as a one-row partial.
    /// Any disclosed-property post-processing (e.g. the boolean `sum > £100k`)
    /// is recomputed by the verifier OUTSIDE the crypto core (M5), not here.
    fn reconstruct_disclosed(
        &self,
        result_shares: &[Self::Share],
    ) -> Result<PartialResult, MpcError> {
        if result_shares.len() != 1 {
            return Err(MpcError::Protocol(
                "reconstruct_disclosed: expected exactly one result sharing".into(),
            ));
        }
        let sum = self.reconstruct(&result_shares[0])?;
        Ok(PartialResult {
            holder: HolderId::new("federation"),
            vars: vec![oxrdf::Variable::new_unchecked("cumulative")],
            rows: vec![vec![Some(oxrdf::Term::Literal(
                oxrdf::Literal::new_typed_literal(
                    sum.value().to_string(),
                    oxrdf::vocab::xsd::INTEGER,
                ),
            ))]],
        })
    }
}

impl ShamirBackend {
    /// [`MpcBackend::share_private_input`] with the holder's input shared through
    /// `source` ([`DistributedRandomness::vss_own_input`]), under the same bound on the
    /// input. With [`crate::coin_toss::CoinTossRandomness`] the holder shares its own value
    /// and the parties check that the shares are consistent. The bound is checked by the
    /// holder on its own value, and a holder that does not follow the protocol can skip it.
    ///
    /// Refuses a source whose `(n, t)` differs from this backend's, and a sharing that is not
    /// the canonical `n`-party sharing; a source that cannot share a holder's own input
    /// ([`crate::prss::PrssRandomness`]) fails closed with its own error.
    pub fn share_private_input_through(
        &self,
        source: &mut dyn DistributedRandomness,
        holder: &Holder,
    ) -> Result<Vec<ShareVec>, MpcError> {
        let v = self.private_input_value(holder)?;
        self.share_values_through(source, &[Fp::new(v)])
    }

    /// The holder's single private contribution, in the clear, before any
    /// randomness is drawn. The private contribution is named by a convention
    /// fragment: a single integer the holder agrees to *secret-share* (not
    /// disclose). We use the dedicated private-salary fragment.
    pub(crate) fn private_input_value(&self, holder: &Holder) -> Result<u64, MpcError> {
        let private = holder.evaluate_local(PRIVATE_SALARY_FRAGMENT)?;
        self.bounded_private_input(extract_single_integer(&private)?)
    }

    /// Refuse a private input above `⌊(p − 1) / n⌋`. The sum of one input per party is
    /// then below `p`, so it never wraps: a wrapped sum is a small field element that no
    /// later range check can tell from a true one. The check runs on the holder's own
    /// cleartext, before any sharing. The error names the bound and never the value.
    fn bounded_private_input(&self, v: u64) -> Result<u64, MpcError> {
        let max = (P - 1) / self.n as u64;
        if v > max {
            return Err(MpcError::Protocol(format!(
                "private input exceeds {max}, the largest value whose sum over {} parties \
                 cannot wrap the field",
                self.n
            )));
        }
        Ok(v)
    }

    /// The holder's private contribution VECTOR, in the clear and in the
    /// documented positional (value-sorted) row order, before any randomness is
    /// drawn.
    fn private_input_values(&self, holder: &Holder, fragment: &str) -> Result<Vec<Fp>, MpcError> {
        let private = holder.evaluate_local(fragment)?;
        let mut values = extract_integer_vector(&private)?;
        // Positional row-binding: a deterministic order so two holders' batches
        // line up by index regardless of local row order (the documented contract).
        values.sort_unstable();
        values
            .into_iter()
            .map(|v| self.bounded_private_input(v).map(Fp::new))
            .collect()
    }

    /// One [`DistributedRandomness::vss_own_input`] per value, in order, each
    /// refused unless it is the canonical sharing for this backend's `n`. Refuses
    /// a source whose `(n, t)` differs from this backend's before any draw.
    pub(crate) fn share_values_through(
        &self,
        source: &mut dyn DistributedRandomness,
        values: &[Fp],
    ) -> Result<Vec<ShareVec>, MpcError> {
        require_source_matches(source, self)?;
        values
            .iter()
            .map(|v| checked_vss_own_input(source, self.n, *v))
            .collect()
    }

    /// [`MpcBackend::share_private_inputs`] with every row shared through `source`
    /// ([`DistributedRandomness::vss_own_input`]), one call per row in the
    /// value-sorted row order. Same refusals as
    /// [`Self::share_private_input_through`].
    pub fn share_private_inputs_through(
        &self,
        source: &mut dyn DistributedRandomness,
        holder: &Holder,
        fragment: &str,
    ) -> Result<Vec<ShareVec>, MpcError> {
        let values = self.private_input_values(holder, fragment)?;
        self.share_values_through(source, &values)
    }
}

/// The fragment a holder evaluates to surface its single private salary as a
/// value to be SECRET-SHARED (not disclosed). Kept distinct from any disclosed
/// fragment to make the disclose-vs-hide boundary explicit at the call site.
const PRIVATE_SALARY_FRAGMENT: &str =
    "PREFIX ex: <http://ex/> SELECT ?salary WHERE { ?p ex:salary ?salary }";

/// Pull a single non-negative integer out of a one-row / one-column partial.
/// Anything else (no rows, many rows, non-integer, multiple columns) is a
/// protocol error — we never guess a private input.
fn extract_single_integer(p: &PartialResult) -> Result<u64, MpcError> {
    if p.rows.len() != 1 {
        return Err(MpcError::Protocol(format!(
            "private input must be exactly one row, got {}",
            p.rows.len()
        )));
    }
    if p.vars.len() != 1 || p.rows[0].len() != 1 {
        return Err(MpcError::Protocol(
            "private input must be exactly one column".into(),
        ));
    }
    match &p.rows[0][0] {
        Some(oxrdf::Term::Literal(l)) => l
            .value()
            .parse::<u64>()
            .map_err(|e| MpcError::Protocol(format!("private input not a u64 integer: {e}"))),
        other => Err(MpcError::Protocol(format!(
            // The rejected binding is a holder's PRIVATE input. Name its kind so
            // the holder can fix its projection; never echo the value.
            "private input must be an integer literal, got {}",
            crate::partial::term_slot_kind(other.as_ref())
        ))),
    }
}

/// [OPUS-4.8] sq-dwb5 — pull a VECTOR of non-negative integers out of a
/// single-column (any number of rows) partial — the batched generalisation of
/// [`extract_single_integer`]. Each row must bind exactly one integer literal in
/// the one projected column; an empty result is a valid empty vector (a holder
/// with no private rows contributes nothing). A multi-column partial, a missing
/// binding, or a non-integer literal is a protocol error — we never guess.
/// Values are returned in the holder's local row order; the caller imposes the
/// row-binding order (see [`ShamirBackend::share_private_inputs`]).
fn extract_integer_vector(p: &PartialResult) -> Result<Vec<u64>, MpcError> {
    if p.vars.len() != 1 {
        return Err(MpcError::Protocol(format!(
            "batched private input must project exactly one column, got {}",
            p.vars.len()
        )));
    }
    p.rows
        .iter()
        .map(|row| {
            // Fail closed on a malformed row shape: the column COUNT is checked
            // once via `p.vars.len()`, but a hand-built / adversarial
            // `PartialResult` can desync the per-row arity from `vars`. Require
            // each row to carry exactly one cell so a multi-column row can't
            // silently mis-extract by ignoring the trailing columns.
            if row.len() != 1 {
                return Err(MpcError::Protocol(format!(
                    "batched private input row must have exactly one column, got {}",
                    row.len()
                )));
            }
            match row.first() {
                Some(Some(oxrdf::Term::Literal(l))) => l.value().parse::<u64>().map_err(|e| {
                    MpcError::Protocol(format!("batched private input not a u64 integer: {e}"))
                }),
                other => Err(MpcError::Protocol(format!(
                    // Same rule as the single-row path: kind only, no value.
                    "batched private input must be an integer literal in each row, got {}",
                    crate::partial::term_slot_kind(other.and_then(|slot| slot.as_ref()))
                ))),
            }
        })
        .collect()
}

/// Multiply two degree-`t` sharings and open the product, and only the product.
///
/// The shares of the product lie on `f(x)·g(x)`, a polynomial of degree `2t` that depends on
/// both operands' sharings. Each party therefore first adds its share of a random sharing of
/// zero ([`DistributedRandomness::shared_zero_2t`]). The opened polynomial is then uniform among
/// those of degree `2t` with the value `a·b` at zero, as far as any `t` parties can tell. The
/// open needs `n ≥ 2t + 1` and finds or corrects wrong shares only above that, as
/// [`reconstruct_degree`] describes.
pub fn open_product(
    source: &mut dyn DistributedRandomness,
    a: &[Share],
    b: &[Share],
) -> Result<Fp, MpcError> {
    let (n, t) = (source.parties(), source.threshold());
    let degree = t
        .checked_mul(2)
        .filter(|&degree| degree < n)
        .ok_or_else(|| {
            MpcError::Protocol(format!(
                "open_product: n = {n}, t = {t}, but opening a product needs n >= 2t+1"
            ))
        })?;
    let product = mul_shares_raw(a, b)?;
    let zero = checked_shared_zero_2t(source, n)?;
    reconstruct_degree(&add_shares(&product, &zero)?, degree)
}

/// [`ShamirDealer::degree_reduce`] with every re-sharing drawn through the
/// [`DistributedRandomness`] seam: each recombination party re-shares its own
/// degree-`2t` share with [`DistributedRandomness::vss_own_input`]. The single-dealer
/// simulation draws exactly what `degree_reduce` always drew, so its output is
/// unchanged; a source that cannot share a party's own value (PRSS today) makes this
/// fail closed with that source's error, and a re-sharing that is not the canonical
/// `n`-party sharing on `x = 1..=n` is refused. Same preconditions and security model
/// as [`ShamirDealer::degree_reduce`]; the caller must pass a source whose
/// `(parties(), threshold())` match the `(n, t)` that produced `shares_2t`. That
/// match is a caller PRECONDITION, not something this function can verify: a source
/// that under-reports `t` while `2t+1 <= n` still holds passes every check here and
/// yields a silently WRONG reduction (too few recombination points for the true
/// degree-`2t` polynomial), rather than an error.
pub fn degree_reduce_through(
    source: &mut dyn DistributedRandomness,
    shares_2t: &[Share],
) -> Result<Vec<Share>, MpcError> {
    let (n, t) = (source.parties(), source.threshold());
    // The source's `(n, t)` is caller-supplied metadata: compute the recombination
    // count without overflow and require the honest-majority bound `n >= 2t+1`
    // before using either value.
    let recomb = t
        .checked_mul(2)
        .and_then(|v| v.checked_add(1))
        .filter(|&r| r <= n)
        .ok_or_else(|| {
            MpcError::Protocol(format!(
                "degree_reduce: the randomness source reports n = {n}, t = {t}; \
                 honest-majority reduction needs n >= 2t+1"
            ))
        })?;
    // Fail-closed precondition: we need n >= 2t+1 distinct party points so the
    // degree-2t polynomial is over-determined and 2t+1 recombination points
    // exist. (Equivalently: the supplied sharing must cover the full party set.)
    if shares_2t.len() < recomb {
        return Err(MpcError::Protocol(format!(
            "degree_reduce: need a degree-2t product sharing on n >= 2t+1 = {} parties, \
             got {} shares (honest-majority needs n >= 2t+1 to reduce a degree-2t product)",
            recomb,
            shares_2t.len()
        )));
    }
    if shares_2t.len() != n {
        return Err(MpcError::Protocol(format!(
            "degree_reduce: expected the full {}-party sharing, got {} shares",
            n,
            shares_2t.len()
        )));
    }
    // `[OPUS-4.8]` Strict canonical-point check (Copilot #119, sq-dvuc). The
    // whole reduction is a FIXED public linear map that ASSUMES the input is
    // the full n-party degree-2t sharing on the canonical points `x = 1..=n`
    // *in order*: the recombination λ-weights below are derived from the first
    // 2t+1 x-coords and then paired BY POSITION with the fresh sub-sharings
    // (each checked below to be on `x = 1..=n` in order). A permuted or
    // non-canonical input would silently produce a WRONG reduced sharing, so we
    // fail closed here rather than mis-reduce. (We choose the strict-canonical
    // contract — matching the docs — over deriving weights from arbitrary x:
    // it is simplest and the only ordering any in-process backend ever builds.)
    for (i, s) in shares_2t.iter().enumerate() {
        let expected_x = i as u64 + 1;
        if s.x != expected_x {
            return Err(MpcError::Protocol(format!(
                "degree_reduce: input must be the canonical n-party sharing on x = 1..={}, \
                 in order; share[{i}] is on x = {} (expected {expected_x})",
                n, s.x
            )));
        }
    }

    // Public recombination vector: the Lagrange-at-0 weights for the first
    // 2t+1 evaluation points. H(0) = Σ_{i=1}^{2t+1} λ_i · H(x_i), a FIXED
    // public linear map (depends only on the party points, never on secrets).
    // After the canonical-point check above, these are exactly `x = 1..=2t+1`.
    let recomb_points: Vec<u64> = shares_2t[..recomb].iter().map(|s| s.x).collect();
    let lambdas = lagrange_zero_weights(&recomb_points);

    // Step 2: each of the 2t+1 recombination parties re-shares its degree-2t
    // share h_i under a FRESH, independent degree-t polynomial. Each re-sharing
    // is an n-vector of sub-shares on the canonical points x = 1..n.
    let mut resharings: Vec<Vec<Share>> = Vec::with_capacity(recomb);
    for s in &shares_2t[..recomb] {
        let sub = source.vss_own_input(s.y)?;
        // Fail closed on a malformed source result: the accumulation below pairs
        // sub-shares with output parties BY POSITION, so a short (or long) or
        // non-canonical re-sharing would silently drop or misplace a
        // contribution. Every re-sharing must be the full n-party sharing on
        // `x = 1..=n`, in order.
        crate::randomness::require_canonical_sharing(&sub, n).map_err(|_| {
            MpcError::Protocol(format!(
                "degree_reduce: the randomness source returned a re-sharing that is not the \
                 canonical {n}-party sharing on x = 1..={n} ({} shares)",
                sub.len()
            ))
        })?;
        resharings.push(sub);
    }

    // Step 3: every party j locally forms Σ_i λ_i · (sub-share i held by j).
    // The λ_i are public scalars, the sub-sharings are degree-t, so the result
    // is a degree-t sharing of Σ_i λ_i·h_i = H(0) = a·b.
    let mut reduced: Vec<Share> = shares_2t
        .iter()
        .map(|s| Share {
            x: s.x,
            y: Fp::zero(),
        })
        .collect();
    for (i, sub) in resharings.iter().enumerate() {
        let lambda = lambdas[i];
        for (out, sub_share) in reduced.iter_mut().zip(sub.iter()) {
            // `[OPUS-4.8]` Real fail-closed x-alignment check (Copilot #119,
            // sq-dvuc). The accumulation pairs each output party with the
            // sub-share at the SAME position, which is only correct when both
            // run over the canonical points `x = 1..=n` in order. This was a
            // `debug_assert_eq!`, which is COMPILED OUT in release — so a
            // position/point mismatch could silently mis-accumulate in release
            // builds. A real `if` guarantees it in both profiles. (Given the
            // canonical-point checks on the input and on every re-sharing above,
            // this is unreachable; it is a defence-in-depth invariant, not a
            // redundant assertion.)
            if out.x != sub_share.x {
                return Err(MpcError::Protocol(format!(
                    "degree_reduce: resharing point misalignment — output party x = {} \
                     paired with sub-share x = {} (resharings must use the canonical \
                     points x = 1..={} in order)",
                    out.x, sub_share.x, n
                )));
            }
            out.y = out.y.add(lambda.mul(sub_share.y));
        }
    }
    Ok(reduced)
}

#[cfg(test)]
mod tests {
    //! M3 Shamir tests. The load-bearing ones are:
    //! - `reconstruct_*`: the secret-sharing LAYER is correct (round-trips, and
    //!   the threshold actually hides the secret below `t+1` shares).
    //! - `secure_sum_*`: `run_secure` computes the cumulative aggregate over
    //!   shares so that reconstructing it equals the PLAINTEXT sum — the M3
    //!   differential for the secure computation itself.
    use super::*;

    #[test]
    fn share_then_reconstruct_roundtrips() {
        // Use the seedable test RNG so the simulation is reproducible; the
        // PRODUCTION path uses the OS-seeded CSPRNG (see `production_csprng_*`).
        let b = ShamirBackend::new_seeded(4, 0xC0FFEE).unwrap();
        let mut dealer = b.dealer();
        for secret in [0u64, 1, 42, 100_000, crate::field::P - 1] {
            let shares = dealer.share(Fp::new(secret));
            assert_eq!(shares.len(), 4);
            // Full set reconstructs.
            assert_eq!(b.reconstruct(&shares).unwrap(), Fp::new(secret));
            // Any t+1 subset reconstructs (threshold t = (4-1)/2 = 1 → 2 shares).
            assert_eq!(b.threshold(), 1);
            assert_eq!(b.reconstruct(&shares[..2]).unwrap(), Fp::new(secret));
        }
    }

    #[test]
    fn fewer_than_threshold_plus_one_shares_cannot_reconstruct() {
        // t = 1, so a SINGLE share is below threshold: reconstruction must error,
        // not silently return a wrong/honest-looking value.
        let b = ShamirBackend::new_seeded(4, 1).unwrap();
        let shares = b.dealer().share(Fp::new(73));
        let err = b.reconstruct(&shares[..1]).unwrap_err();
        assert!(matches!(err, MpcError::Protocol(_)));
    }

    #[test]
    fn production_csprng_share_reconstruct_roundtrips() {
        // The PRODUCTION path (OS-seeded ChaCha20 CSPRNG, sq-1vt) must still
        // produce correct sharings: round-trip the secret through fresh dealers.
        let b = ShamirBackend::new(4).unwrap();
        for secret in [0u64, 1, 42, 100_000, crate::field::P - 1] {
            let shares = b.dealer().share(Fp::new(secret));
            assert_eq!(b.reconstruct(&shares).unwrap(), Fp::new(secret));
        }
    }

    #[test]
    fn production_csprng_two_dealers_use_independent_randomness() {
        // sq-1vt unpredictability witness: two dealers minted from the SAME
        // (production) backend must NOT produce identical shares for the same
        // secret — each `dealer()` mints a fresh OS-seeded CSPRNG, so the masking
        // polynomials differ. (Collision is cryptographically negligible.)
        let b = ShamirBackend::new(5).unwrap(); // t = 2 → random coeffs present
        let s1 = b.dealer().share(Fp::new(42));
        let s2 = b.dealer().share(Fp::new(42));
        // Both reconstruct to 42 ...
        assert_eq!(b.reconstruct(&s1).unwrap(), Fp::new(42));
        assert_eq!(b.reconstruct(&s2).unwrap(), Fp::new(42));
        // ... but the share vectors differ (different random masking polynomials).
        assert_ne!(
            s1, s2,
            "two production dealers reused the same masking randomness"
        );
    }

    #[test]
    fn threshold_hides_secret_information_theoretically() {
        // CONFIDENTIALITY witness: with t = 2 (n = 5), any 2 shares are
        // consistent with EVERY candidate secret. Concretely: there exists a
        // valid polynomial through the 2 shares for any chosen f(0). We show the
        // 2 shares do not determine the secret by exhibiting two different
        // secrets whose sharings agree on the same 2 points.
        let b = ShamirBackend::new_seeded(5, 7).unwrap();
        assert_eq!(b.threshold(), 2);
        let shares_a = b.dealer().share(Fp::new(1000));
        // For ANY two of A's shares, a degree-2 poly through them + a third
        // chosen point reconstructs a DIFFERENT secret — i.e. 2 points underdet.
        let two = &shares_a[..2];
        // Forge a third share that, with the two, interpolates to secret 2000.
        // (Existence of such a forge is exactly the information-theoretic hiding
        // argument: 2 points leave the constant term free.)
        let target = Fp::new(2000);
        let forged_third = forge_third_share(two, target);
        let mut combined = two.to_vec();
        combined.push(forged_third);
        assert_eq!(
            reconstruct_at_zero(&combined, 2).unwrap(),
            target,
            "2 shares are consistent with a different secret → they hide it"
        );
    }

    /// Given 2 shares on a degree-2 polynomial, produce a 3rd share (at a fresh
    /// x) such that the 3 interpolate to `target` at x=0. Demonstrates the
    /// hiding property; test-only.
    fn forge_third_share(two: &[Share], target: Fp) -> Share {
        // Pick x3 distinct from the two.
        let x3 = (1..=1000u64)
            .find(|x| two.iter().all(|s| s.x != *x))
            .unwrap();
        // We need f(0)=target with f through (x1,y1),(x2,y2),(x3,y3). Solve y3 so
        // the Lagrange-at-0 of the three equals target.
        // target = y1 L1 + y2 L2 + y3 L3  where Li are the Lagrange weights at 0.
        let xs = [two[0].x, two[1].x, x3];
        let weight = |i: usize| -> Fp {
            let xi = Fp::new(xs[i]);
            let mut num = Fp::one();
            let mut den = Fp::one();
            for (j, &xj) in xs.iter().enumerate() {
                if i == j {
                    continue;
                }
                let xj = Fp::new(xj);
                num = num.mul(xj.neg());
                den = den.mul(xi.sub(xj));
            }
            num.mul(den.inv())
        };
        let l1 = weight(0);
        let l2 = weight(1);
        let l3 = weight(2);
        // y3 = (target - y1 L1 - y2 L2) / L3.
        let rhs = target.sub(two[0].y.mul(l1)).sub(two[1].y.mul(l2));
        let y3 = rhs.mul(l3.inv());
        Share { x: x3, y: y3 }
    }

    #[test]
    fn secure_sum_equals_plaintext_sum() {
        // THE M3 differential for run_secure: secret-share four private salaries,
        // run the secure cumulative sum, reconstruct — must equal the plaintext
        // sum. This is the flatmate cumulative-salary aggregate.
        let salaries = [30_000u64, 45_000, 28_000, 51_000];
        let plaintext_sum: u64 = salaries.iter().sum();

        let mut dealer = ShamirBackend::new_seeded(4, 0xABCD).unwrap().dealer();
        let shared: Vec<ShareVec> = salaries.iter().map(|&s| dealer.share(Fp::new(s))).collect();

        let backend = ShamirBackend::new(4).unwrap(); // reconstruction is RNG-free
        let summed = backend.run_secure(&shared).unwrap();
        let out = backend.reconstruct_disclosed(&summed).unwrap();

        // Disclosed partial carries exactly the cumulative integer.
        assert_eq!(out.rows.len(), 1);
        let got = match &out.rows[0][0] {
            Some(oxrdf::Term::Literal(l)) => l.value().parse::<u64>().unwrap(),
            other => panic!("expected integer literal, got {other:?}"),
        };
        assert_eq!(got, plaintext_sum, "secure sum must equal plaintext sum");
    }

    #[test]
    fn secure_sum_zero_and_single() {
        // Edge: a single holder's "sum" is its own value; reconstructs to it.
        let mut dealer = ShamirBackend::new_seeded(3, 5).unwrap().dealer();
        let one = vec![dealer.share(Fp::new(12345))];
        let backend = ShamirBackend::new(3).unwrap();
        let summed = backend.run_secure(&one).unwrap();
        let got = backend.reconstruct(&summed[0]).unwrap();
        assert_eq!(got, Fp::new(12345));
    }

    #[test]
    fn n_too_small_is_a_protocol_error() {
        for n in [0, 1] {
            for backend in [ShamirBackend::new(n), ShamirBackend::new_seeded(n, 7)] {
                assert_eq!(
                    backend.unwrap_err(),
                    MpcError::Protocol(
                        "Shamir honest-majority backend needs n >= 2 parties".into()
                    )
                );
            }
        }
    }

    #[test]
    fn constructors_at_robust_share_cap_roundtrip() {
        for backend in [
            ShamirBackend::new(1024),
            ShamirBackend::new_seeded(1024, 7),
            ShamirBackend::with_unchecked_threshold(1024, 511),
        ] {
            let backend = backend.unwrap();
            assert_eq!(backend.parties(), 1024);
            assert_eq!(backend.threshold(), 511);
            let secret = Fp::new(42);
            let shares = backend.dealer().share(secret);
            assert_eq!(shares.len(), 1024);
            assert_eq!(backend.reconstruct(&shares).unwrap(), secret);
            assert_eq!(backend.reconstruct(&shares[..512]).unwrap(), secret);
        }
    }

    #[test]
    fn constructors_above_robust_share_cap_are_protocol_errors() {
        for n in [1025, usize::MAX] {
            for backend in [
                ShamirBackend::new(n),
                ShamirBackend::new_seeded(n, 7),
                ShamirBackend::with_unchecked_threshold(n, 0),
            ] {
                let err = backend.unwrap_err();
                assert_eq!(
                    err,
                    MpcError::Protocol(format!(
                        "Shamir backend: share count {n} exceeds MAX_ROBUST_SHARES=1024"
                    ))
                );
                assert_eq!(
                    err.to_string(),
                    format!(
                        "MPC protocol precondition violated: Shamir backend: share count {n} exceeds MAX_ROBUST_SHARES=1024"
                    )
                );
            }
        }
    }

    // ---- BGW degree-reduction round (sq-dvuc) [OPUS-4.8] ------------------

    #[test]
    fn degree_reduce_through_the_seam_draws_what_the_dealer_always_drew() {
        // Pinned from `ShamirDealer::degree_reduce` before it was routed through
        // `degree_reduce_through`: the single-dealer simulation's output is unchanged.
        let b = ShamirBackend::new_seeded(5, 0xD7C).unwrap();
        let mut dealer = b.dealer();
        let sa = dealer.share(Fp::new(6));
        let sb = dealer.share(Fp::new(9));
        let prod = mul_shares_raw(&sa, &sb).unwrap();
        let reduced = degree_reduce_through(&mut dealer, &prod).unwrap();
        let ys: Vec<u64> = reduced.iter().map(|s| s.y.value()).collect();
        assert_eq!(
            ys,
            [
                292090551779030435,
                1658655645633629760,
                1793852272350104078,
                697680431928453389,
                675983133582371644
            ]
        );
        assert_eq!(b.reconstruct(&reduced).unwrap(), Fp::new(54));
    }

    #[test]
    fn degree_reduce_through_a_source_without_own_input_sharing_fails_closed() {
        // PRSS generates correlated randomness but cannot share a party's own value,
        // so a reduction drawn through it refuses rather than faking the re-sharing.
        let b = ShamirBackend::new_seeded(3, 0xD7C).unwrap();
        let mut dealer = b.dealer();
        let prod = mul_shares_raw(&dealer.share(Fp::new(2)), &dealer.share(Fp::new(3))).unwrap();
        let mut prss = crate::prss::PrssRandomness::with_simulated_setup(3).unwrap();
        assert!(matches!(
            degree_reduce_through(&mut prss, &prod),
            Err(MpcError::NotYetImplemented { .. })
        ));
    }

    #[test]
    fn degree_reduce_through_rejects_a_malformed_resharing() {
        // The accumulation pairs sub-shares with parties by position, so a malformed
        // re-sharing (any shape, at any of the 2t+1 recombination positions) must be
        // refused by the re-sharing check. Each case corrupts exactly ONE re-sharing.
        use crate::randomness::test_sources::{MalformedSource, SeamMethod, ALL_MALFORMATIONS};
        for skip in 0..5 {
            for how in ALL_MALFORMATIONS {
                let b = ShamirBackend::new_seeded(5, 0xD7C).unwrap();
                let mut dealer = b.dealer();
                let prod =
                    mul_shares_raw(&dealer.share(Fp::new(6)), &dealer.share(Fp::new(9))).unwrap();
                let mut source =
                    MalformedSource::new(b.dealer(), SeamMethod::VssOwnInput, skip, how);
                match degree_reduce_through(&mut source, &prod) {
                    Err(MpcError::Protocol(msg)) => assert!(
                        msg.contains("re-sharing that is not the canonical"),
                        "re-sharing {skip}, {how:?}: refused by the wrong check: {msg}"
                    ),
                    other => panic!(
                        "re-sharing {skip}, {how:?}: a malformed re-sharing must fail closed, \
                         got {other:?}"
                    ),
                }
                assert!(source.fired(), "re-sharing {skip} was never drawn");
            }
        }
    }

    #[test]
    fn degree_reduce_through_rejects_source_metadata_outside_honest_majority() {
        // n = 5 allows t <= 2. A larger t, including one whose 2t+1 overflows,
        // must be refused before any arithmetic or draw relies on it.
        //
        // `usize::MAX / 2 + 3` is the adversarial case the CHECKED arithmetic
        // exists for: with wrapping `2t + 1` it lands on exactly 5 = n, so a plain
        // `2 * t + 1 <= n` test would ACCEPT it and then reduce against a
        // nonsensical threshold. `checked_mul(2)` overflows instead, so the source
        // is refused — and the refusal must come from the source-metadata check,
        // which is why the assertion matches that check's own wording rather than
        // the (similar) share-count message below it.
        let b = ShamirBackend::new_seeded(5, 0xD7C).unwrap();
        let mut dealer = b.dealer();
        let prod = mul_shares_raw(&dealer.share(Fp::new(6)), &dealer.share(Fp::new(9))).unwrap();
        for t in [3, usize::MAX / 2 + 3, usize::MAX / 2, usize::MAX] {
            let mut source = crate::randomness::test_sources::MisreportedThresholdSource {
                inner: b.dealer(),
                t,
            };
            match degree_reduce_through(&mut source, &prod) {
                Err(MpcError::Protocol(msg)) => assert!(
                    msg.contains("the randomness source reports"),
                    "t={t}: refused by the wrong check: {msg}"
                ),
                other => panic!("t={t}: must fail closed, got {other:?}"),
            }
        }
    }

    #[test]
    fn degree_reduce_round_trips_single_product() {
        // Acceptance #1: degree_reduce(shares_2t) round-trips — reconstruct after
        // reduction == reconstruct before == plaintext product. Use n=5 (t=2) so
        // the degree-2t open at degree 2t=4 has the full 5 points, AND the reduced
        // degree-t sharing genuinely has t=2 < 5 (real reduction, not a no-op).
        let b = ShamirBackend::new_seeded(5, 0xD7C).unwrap();
        let t = b.threshold();
        assert_eq!(t, 2);
        let mut dealer = b.dealer();
        for (av, bv) in [
            (0u64, 7u64),
            (1, 1),
            (6, 9),
            (123_456, 654_321),
            (crate::field::P - 1, crate::field::P - 1),
            (crate::field::P - 1, 2),
        ] {
            let sa = dealer.share(Fp::new(av));
            let sb = dealer.share(Fp::new(bv));
            let prod_2t = mul_shares_raw(&sa, &sb).unwrap();
            let expected = Fp::new(av).mul(Fp::new(bv));

            // Reconstruct BEFORE reduction at degree 2t.
            let before = reconstruct_degree(&prod_2t, 2 * t).unwrap();
            assert_eq!(before, expected, "degree-2t product must equal a·b");

            // Reduce, then reconstruct AFTER at degree t.
            let reduced = dealer.degree_reduce(&prod_2t).unwrap();
            assert_eq!(reduced.len(), 5);
            let after = b.reconstruct(&reduced).unwrap();
            assert_eq!(after, expected, "reduced degree-t sharing must equal a·b");
            assert_eq!(before, after, "reduction must preserve the secret");
        }
    }

    #[test]
    fn two_multiplication_chain_a_b_c() {
        // Acceptance #2: a TWO-multiplication chain a·b·c — share a,b,c;
        // mul→degree-reduce→mul→degree-reduce; reconstruct; assert == plaintext
        // a·b·c. Several field values incl. edge values (0, 1, large). This is THE
        // load-bearing test: it proves multiplications now CHAIN.
        let b = ShamirBackend::new_seeded(5, 0xC4A1_5EED).unwrap();
        assert_eq!(b.threshold(), 2); // n=5 → t=2; chain stays well within 2t<n
        let mut dealer = b.dealer();
        let cases = [
            (0u64, 5u64, 9u64),          // zero short-circuits
            (1, 1, 1),                   // identities
            (1, 0, 12345),               // zero in the middle
            (2, 3, 4),                   // small
            (7, 11, 13),                 // small primes
            (100_000, 7, 9),             // mixed magnitude
            (crate::field::P - 1, 2, 3), // large × small × small (wraps mod P)
            (
                crate::field::P - 1,
                crate::field::P - 1,
                crate::field::P - 1,
            ), // all large
        ];
        for (av, bv, cv) in cases {
            let (fa, fb, fc) = (Fp::new(av), Fp::new(bv), Fp::new(cv));
            let expected = fa.mul(fb).mul(fc);

            let sa = dealer.share(fa);
            let sb = dealer.share(fb);
            let sc = dealer.share(fc);

            // mul → degree-reduce → mul → degree-reduce.
            let ab_2t = mul_shares_raw(&sa, &sb).unwrap();
            let ab_t = dealer.degree_reduce(&ab_2t).unwrap();
            let abc_2t = mul_shares_raw(&ab_t, &sc).unwrap();
            let abc_t = dealer.degree_reduce(&abc_2t).unwrap();

            let got = b.reconstruct(&abc_t).unwrap();
            assert_eq!(got, expected, "a·b·c chain failed for ({av}, {bv}, {cv})");
        }
    }

    /// What the parties open is the product plus the source's sharing of zero: the value is the
    /// product, and a source that hides 1 in that sharing moves the opened value by 1.
    #[test]
    fn open_product_opens_the_product_plus_the_sharing_of_zero() {
        use crate::randomness::test_sources::{
            MalformedSource, MisreportedThresholdSource, SeamMethod, ALL_MALFORMATIONS,
            SHAPE_REFUSAL,
        };
        struct HidesOne(ShamirDealer);
        impl DistributedRandomness for HidesOne {
            fn randomness_model(&self) -> crate::randomness::RandomnessModel {
                self.0.randomness_model()
            }
            fn parties(&self) -> usize {
                self.0.parties()
            }
            fn threshold(&self) -> usize {
                DistributedRandomness::threshold(&self.0)
            }
            fn shared_mask(&mut self) -> Result<Vec<Share>, MpcError> {
                self.0.shared_mask()
            }
            fn shared_nonzero_mask(&mut self) -> Result<Vec<Share>, MpcError> {
                self.0.shared_nonzero_mask()
            }
            fn shared_zero_2t(&mut self) -> Result<Vec<Share>, MpcError> {
                Ok(add_constant(&self.0.shared_zero_2t()?, Fp::one()))
            }
            fn vss_own_input(&mut self, secret: Fp) -> Result<Vec<Share>, MpcError> {
                self.0.vss_own_input(secret)
            }
            fn oblivious_shuffle(
                &mut self,
                col: crate::oblivious::SecretColumn,
            ) -> Result<
                (
                    crate::oblivious::SecretColumn,
                    crate::oblivious::ShuffleCost,
                ),
                MpcError,
            > {
                self.0.oblivious_shuffle(col)
            }
        }
        for n in 2..=7 {
            let mut dealer = ShamirBackend::new_seeded(n, 0x0BE2).unwrap().dealer();
            let (a, b) = (dealer.share(Fp::new(6)), dealer.share(Fp::new(7)));
            assert_eq!(open_product(&mut dealer, &a, &b).unwrap(), Fp::new(42));
            let mut source = HidesOne(dealer);
            assert_eq!(open_product(&mut source, &a, &b).unwrap(), Fp::new(43));
        }
        let backend = ShamirBackend::new_seeded(5, 0x0BE3).unwrap();
        let mut dealer = backend.dealer();
        let (a, b) = (dealer.share(Fp::new(6)), dealer.share(Fp::new(7)));
        for how in ALL_MALFORMATIONS {
            let mut source =
                MalformedSource::new(backend.dealer(), SeamMethod::SharedZero2t, 0, how);
            let err = open_product(&mut source, &a, &b).unwrap_err();
            assert!(err.to_string().contains(SHAPE_REFUSAL), "{how:?}: {err}");
        }
        // Five parties cannot open a product of two degree-3 sharings.
        let mut source = MisreportedThresholdSource {
            inner: backend.dealer(),
            t: 3,
        };
        let err = open_product(&mut source, &a, &b).unwrap_err();
        assert!(err.to_string().contains("needs n >= 2t+1"), "{err}");
    }

    #[test]
    fn degree_reduce_precondition_fails_closed() {
        // Acceptance #3: with n < 2t+1, degree_reduce returns the descriptive
        // error (no panic). We cannot build an honest-majority backend with
        // n < 2t+1 (the constructor fixes t = ⌊(n−1)/2⌋), so we simulate the
        // failure by handing degree_reduce a TRUNCATED share vector (fewer than
        // the 2t+1 = n points it needs) — the fail-closed precondition must catch
        // it with MpcError::Protocol, never a panic / wrong answer.
        let b = ShamirBackend::new_seeded(5, 1).unwrap();
        let t = b.threshold(); // 2 → needs 2t+1 = 5 shares
        let mut dealer = b.dealer();
        let prod = {
            let sa = dealer.share(Fp::new(3));
            let sb = dealer.share(Fp::new(4));
            mul_shares_raw(&sa, &sb).unwrap()
        };
        // Too few points to determine the degree-2t = 4 polynomial.
        let too_few = &prod[..2 * t]; // 4 < 2t+1 = 5
        let err = dealer.degree_reduce(too_few).unwrap_err();
        assert!(
            matches!(err, MpcError::Protocol(_)),
            "n < 2t+1 must be a descriptive protocol error, got {err:?}"
        );
        // A vector that has 2t+1 points but is NOT the full n-party set is also a
        // protocol error (degree_reduce expects the canonical full sharing).
        let mut wrong_n = prod.clone();
        wrong_n.push(Share {
            x: 99,
            y: Fp::new(7),
        });
        let err2 = dealer.degree_reduce(&wrong_n).unwrap_err();
        assert!(matches!(err2, MpcError::Protocol(_)), "got {err2:?}");
    }

    #[test]
    fn degree_reduce_rejects_permuted_or_noncanonical_input() {
        // `[OPUS-4.8]` Copilot #119 (sq-dvuc): the canonical-point precondition is
        // enforced by a REAL runtime check (a fail-closed `if`, NOT a
        // `debug_assert!` that compiles out). The reduction is a fixed public
        // linear map that pairs recombination weights / fresh sub-sharings with the
        // input BY POSITION, so a permuted-but-otherwise-valid sharing — or one on
        // non-canonical x-coords — would silently mis-reduce if accepted. Assert it
        // is rejected with `MpcError::Protocol`. Because the guard is a runtime
        // `if`, this test holds identically in debug AND release (`--release`),
        // which is the whole point of the fix.
        let b = ShamirBackend::new_seeded(5, 0x9E2B).unwrap();
        let t = b.threshold();
        assert_eq!(t, 2); // n = 5, needs the full canonical x = 1..=5 in order
        let mut dealer = b.dealer();
        let prod_2t =
            mul_shares_raw(&dealer.share(Fp::new(11)), &dealer.share(Fp::new(13))).unwrap();
        // Sanity: the genuine canonical sharing still reduces correctly.
        let expected = Fp::new(11).mul(Fp::new(13));
        let ok = dealer.degree_reduce(&prod_2t).unwrap();
        assert_eq!(b.reconstruct(&ok).unwrap(), expected);

        // (a) PERMUTED: same shares, swapped order (x no longer 1,2,3,4,5).
        let mut permuted = prod_2t.clone();
        permuted.swap(0, 4); // x = 5,2,3,4,1
        let err_perm = dealer.degree_reduce(&permuted).unwrap_err();
        assert!(
            matches!(err_perm, MpcError::Protocol(_)),
            "permuted input must be a protocol error, got {err_perm:?}"
        );

        // (b) NON-CANONICAL x: full count, in order, but one point shifted off the
        // canonical 1..=n lattice (here party 5 relabelled to x = 6).
        let mut noncanon = prod_2t.clone();
        noncanon[4].x = 6; // x = 1,2,3,4,6
        let err_nc = dealer.degree_reduce(&noncanon).unwrap_err();
        assert!(
            matches!(err_nc, MpcError::Protocol(_)),
            "non-canonical x must be a protocol error, got {err_nc:?}"
        );

        // (c) Off-by-one start (x = 0 reserved for the secret, never a party).
        let mut zero_start = prod_2t;
        zero_start[0].x = 0; // x = 0,2,3,4,5
        let err_zs = dealer.degree_reduce(&zero_start).unwrap_err();
        assert!(
            matches!(err_zs, MpcError::Protocol(_)),
            "x starting at 0 must be a protocol error, got {err_zs:?}"
        );
    }

    #[test]
    fn reduced_sharing_is_genuinely_degree_t() {
        // Acceptance #4: the reduced sharing is genuinely degree-t — any t+1 of
        // the new shares reconstruct the same secret, and a DIFFERENT t+1 subset
        // agrees. (If the reduction left the sharing at degree 2t, a t+1 subset
        // would interpolate to a WRONG value.) Use n=7 (t=3) so there are several
        // distinct t+1 = 4 subsets to compare and ample headroom over 2t=6.
        let b = ShamirBackend::new_seeded(7, 0x7E57).unwrap();
        let t = b.threshold();
        assert_eq!(t, 3);
        let mut dealer = b.dealer();
        let (av, bv) = (4321u64, 8765u64);
        let expected = Fp::new(av).mul(Fp::new(bv));
        let prod_2t =
            mul_shares_raw(&dealer.share(Fp::new(av)), &dealer.share(Fp::new(bv))).unwrap();
        let reduced = dealer.degree_reduce(&prod_2t).unwrap();
        assert_eq!(reduced.len(), 7);

        // First t+1 shares reconstruct the secret (use reconstruct_at_zero so we
        // interpolate EXACTLY t+1 points at degree t — no robustness fallback).
        let lo = reconstruct_at_zero(&reduced[..t + 1], t).unwrap();
        assert_eq!(lo, expected, "first t+1 reduced shares must give a·b");
        // A DIFFERENT, disjoint-ish t+1 subset agrees → consistent degree-t poly.
        let hi = reconstruct_at_zero(&reduced[reduced.len() - (t + 1)..], t).unwrap();
        assert_eq!(hi, expected, "last t+1 reduced shares must also give a·b");
        assert_eq!(lo, hi, "two t+1 subsets must agree (degree exactly t)");

        // Negative control: the ORIGINAL degree-2t product is NOT degree-t — any
        // t+1 of its shares interpolated AT DEGREE t give the WRONG value (it
        // takes 2t+1 of them). This pins that the reduction actually did work.
        let wrong = reconstruct_at_zero(&prod_2t[..t + 1], t).unwrap();
        assert_ne!(
            wrong, expected,
            "t+1 points of the degree-2t product must NOT give a·b (sanity: reduction was real)"
        );
    }

    #[test]
    fn share_private_input_from_holder_roundtrips() {
        // End-to-end: a holder's PRIVATE salary is shared (not disclosed), summed
        // with another holder's, and reconstructed to the plaintext total.
        const PFX: &str =
            "@prefix ex: <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";
        let alice = Holder::from_rdf(
            "alice",
            &format!("{PFX} ex:alice ex:salary \"30000\"^^xsd:integer ."),
            "turtle",
        )
        .unwrap();
        let bob = Holder::from_rdf(
            "bob",
            &format!("{PFX} ex:bob ex:salary \"45000\"^^xsd:integer ."),
            "turtle",
        )
        .unwrap();

        // Production backend (OS-seeded CSPRNG) — the round-trip is seed-agnostic.
        let backend = ShamirBackend::new(2).unwrap();
        let mut sa = backend.share_private_input(&alice).unwrap();
        let sb = backend.share_private_input(&bob).unwrap();
        sa.extend(sb);
        let summed = backend.run_secure(&sa).unwrap();
        let got = backend.reconstruct(&summed[0]).unwrap();
        assert_eq!(got, Fp::new(75_000));
    }

    /// [OPUS-4.8] sq-dwb5 — BACKWARD-COMPAT: the single-scalar `share_private_input`
    /// path is unchanged, AND the default `share_private_inputs` over the fixed
    /// single-salary fragment yields the SAME length-1 batch (the k=1 special case
    /// the generalisation must preserve).
    #[test]
    fn share_private_inputs_subsumes_single_scalar_path() {
        const PFX: &str =
            "@prefix ex: <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";
        let alice = Holder::from_rdf(
            "alice",
            &format!("{PFX} ex:alice ex:salary \"30000\"^^xsd:integer ."),
            "turtle",
        )
        .unwrap();
        let backend = ShamirBackend::new(2).unwrap();
        // The original single path still works.
        let single = backend.share_private_input(&alice).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(backend.reconstruct(&single[0]).unwrap(), Fp::new(30_000));
        // The batched path over the SAME single-salary fragment yields one row.
        let batched = backend
            .share_private_inputs(&alice, PRIVATE_SALARY_FRAGMENT)
            .unwrap();
        assert_eq!(batched.len(), 1, "k=1 special case is a length-1 batch");
        assert_eq!(backend.reconstruct(&batched[0]).unwrap(), Fp::new(30_000));
    }

    /// [OPUS-4.8] sq-dwb5 — ROW-BINDING end-to-end: two holders each have a
    /// MULTI-ROW private salary column; the batched share + the multi-row secure
    /// aggregate (`batched::per_row_sum`) over their positional batches equals the
    /// plaintext per-row sum. The value-sort row-binding makes the two holders'
    /// rows line up by position regardless of local triple order. This is the
    /// multi-row path the single-scalar `share_private_input` could not express.
    #[test]
    fn batched_multi_row_per_holder_aggregate_matches_plaintext() {
        use crate::batched::{per_row_sum, BatchedShares, RowBinding};
        const PFX: &str =
            "@prefix ex: <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";
        // Each holder has a 3-row salary column (e.g. monthly payslips). The triples
        // are written in DIFFERENT orders per holder to exercise the value-sort.
        let alice = Holder::from_rdf(
            "alice",
            &format!(
                "{PFX} ex:a1 ex:salary \"3000\"^^xsd:integer . \
                 ex:a2 ex:salary \"1000\"^^xsd:integer . \
                 ex:a3 ex:salary \"2000\"^^xsd:integer ."
            ),
            "turtle",
        )
        .unwrap();
        let bob = Holder::from_rdf(
            "bob",
            &format!(
                "{PFX} ex:b1 ex:salary \"500\"^^xsd:integer . \
                 ex:b2 ex:salary \"1500\"^^xsd:integer . \
                 ex:b3 ex:salary \"2500\"^^xsd:integer ."
            ),
            "turtle",
        )
        .unwrap();

        let frag = PRIVATE_SALARY_FRAGMENT; // SELECT ?salary WHERE { ?p ex:salary ?salary }
        let backend = ShamirBackend::new_seeded(5, 0xBA7C).unwrap();
        let a = BatchedShares::new(
            backend.share_private_inputs(&alice, frag).unwrap(),
            RowBinding::Positional,
        )
        .unwrap();
        let b = BatchedShares::new(
            backend.share_private_inputs(&bob, frag).unwrap(),
            RowBinding::Positional,
        )
        .unwrap();
        assert_eq!(a.len(), 3);
        assert_eq!(b.len(), 3);

        let summed = per_row_sum(&[a, b]).unwrap();
        let got = summed.reconstruct(&backend).unwrap();
        // Value-sorted: alice = [1000,2000,3000], bob = [500,1500,2500] → per-row
        // sums [1500, 3500, 5500].
        assert_eq!(got, vec![Fp::new(1500), Fp::new(3500), Fp::new(5500)]);
    }

    /// [OPUS-4.8] sq-dwb5 — `extract_integer_vector` must fail CLOSED on a row
    /// whose arity desyncs from `vars`: a malformed/adversarial `PartialResult`
    /// can claim one column in `vars` yet carry rows with extra cells. We must
    /// reject (not silently use the first column and drop the rest).
    #[test]
    fn extract_integer_vector_rejects_multi_column_row() {
        use crate::partial::PartialResult;
        use oxrdf::{Literal, Term, Variable};
        let int = |n: u64| Some(Term::Literal(Literal::from(n as i64)));
        let p = PartialResult {
            holder: crate::partial::HolderId::new("mallory"),
            // `vars` claims a single column...
            vars: vec![Variable::new("salary").unwrap()],
            // ...but a row sneaks in a second cell.
            rows: vec![vec![int(1000)], vec![int(2000), int(9999)]],
        };
        let err = extract_integer_vector(&p).unwrap_err();
        assert!(
            matches!(&err, MpcError::Protocol(m) if m.contains("exactly one column")),
            "expected per-row arity rejection, got {err:?}"
        );

        // A well-formed single-column partial still extracts in row order.
        let ok = PartialResult {
            holder: crate::partial::HolderId::new("alice"),
            vars: vec![Variable::new("salary").unwrap()],
            rows: vec![vec![int(1000)], vec![int(2000)]],
        };
        assert_eq!(extract_integer_vector(&ok).unwrap(), vec![1000, 2000]);
    }

    // =====================================================================
    // [OPUS-4.8] sq-qcnn.26 — DIRECT mutation-directed tests for the Shamir
    // share/reconstruct algebra. VALUE assertions on the dealer accessors, the
    // fail-closed degree-reduce precondition, the per-operator security
    // boundary, and the secret-key Debug redaction — surface the round-trip
    // tests do not pin tightly enough for the mutation ratchet. Semi-honest
    // scope only; NO protocol logic changed, NO security claim (sq-qhy4).
    // =====================================================================

    #[test]
    fn dealer_parties_and_threshold_mirror_backend() {
        // A constant-return mutant on either accessor would desync it from the
        // backend silently; pin both to the exact honest-majority values.
        for n in [2usize, 3, 4, 5, 7] {
            let b = ShamirBackend::new_seeded(n, 0x1234 + n as u64).unwrap();
            let dealer = b.dealer();
            assert_eq!(dealer.parties(), n, "dealer.parties() must equal n");
            assert_eq!(
                dealer.threshold(),
                (n - 1) / 2,
                "dealer.threshold() = floor((n-1)/2)"
            );
            assert_eq!(dealer.threshold(), b.threshold());
        }
    }

    #[test]
    fn degree_reduce_deficient_backend_fails_closed_not_panics() {
        // A DEFICIENT config n < 2t+1 (unbuildable by the honest-majority
        // constructor) is what the `with_unchecked_threshold` escape hatch
        // exists to exercise: degree_reduce over the FULL n-party sharing must
        // return a descriptive MpcError::Protocol, NEVER panic / mis-reduce.
        //
        // The guard this pins now lives in `degree_reduce_through`, which
        // `degree_reduce` delegates to: the recombination count `2t + 1` is
        // computed with CHECKED arithmetic from the randomness source's reported
        // `(n, t)` and accepted only while it is `<= n`. On every deficient config
        // below that filter rejects, so the reduction returns before deriving any
        // λ-weight or drawing any re-sharing. Drop the `<= n` filter and the
        // too-short sharing reaches the `[..recomb]` slice, which is out of range
        // on the deficient n-party vector → PANIC (a caught mutant) rather than
        // the original's clean Protocol. The spread of (n, t) puts n at several
        // offsets from 2t+1 so each arithmetic variant (2*t → 2/t, 2+t; 2*t+1 →
        // 2*t-1, 2*t*1) diverges on at least one config.
        for &(n, t) in &[(3usize, 2usize), (4, 2), (5, 3), (6, 3)] {
            let b = ShamirBackend::with_unchecked_threshold(n, t).unwrap(); // n < 2t+1
            let mut dealer = b.dealer();
            let shares = dealer.share(Fp::new(42)); // the full n-party sharing
            assert_eq!(shares.len(), n);
            let err = dealer.degree_reduce(&shares).unwrap_err();
            assert!(
                matches!(err, MpcError::Protocol(_)),
                "deficient n={n} < 2t+1 (t={t}) must fail closed with Protocol, got {err:?}"
            );
        }
    }

    #[test]
    fn equality_open_semi_honest_only_at_minimal_odd_n() {
        // The degree-2t equality / hidden-value open carries ZERO Reed–Solomon
        // redundancy at the minimal honest-majority n = 2t+1 (odd n), so its
        // per-operator security is SEMI-HONEST-ONLY there — the load-bearing
        // no-detection boundary (contrast the degree-t aggregate, which stays
        // robust). Pinned at n=5 (t=2) and n=7 (t=3): there 2*t differs from a
        // mutated 2+t / 2/t and yields a DIFFERENT descriptor, so the exact-value
        // assertion kills the arithmetic mutant on the degree-2t computation.
        for &(n, t) in &[(5usize, 2usize), (7, 3)] {
            let b = ShamirBackend::new(n).unwrap();
            assert_eq!(b.threshold(), t);
            let eq = b.operator_security(OperatorClass::EqualityJoin);
            assert_eq!(
                eq.malicious_security(0),
                MaliciousSecurity::SemiHonestOnly,
                "degree-2t equality open at n=2t+1={n} has zero RS redundancy → semi-honest-only"
            );
        }
        // Even n gains exactly one redundant share at degree 2t → detect-and-abort
        // (NOT semi-honest-only): a genuinely different descriptor at the same t.
        let b6 = ShamirBackend::new(6).unwrap(); // t=2, degree 2t=4, n=6 > 2t+1=5
        assert_eq!(
            b6.operator_security(OperatorClass::EqualityJoin)
                .malicious_security(0),
            MaliciousSecurity::HonestMajorityAbort,
            "n=6 degree-2t open has one redundant share → detect-and-abort"
        );
    }

    #[test]
    fn malicious_security_no_redundancy_branch_is_semi_honest_only() {
        // The `n <= t+1` NO-REDUNDANCY arm of malicious_security() returns
        // SemiHonestOnly (tampering is information-theoretically undetectable at
        // exactly t+1 shares). It is UNREACHABLE via the honest-majority
        // constructor (which fixes t=floor((n-1)/2), so every valid n has n>t+1),
        // hence untested end-to-end — the with_unchecked_threshold escape hatch
        // exercises it. Pinned at the boundary n == t+1, where the guard's `t+1`
        // arithmetic is load-bearing: a `t+1`->`t` (or `t-1`) mutation moves n out
        // of the no-redundancy arm and mis-reports HonestMajorityAbort instead.
        let b = ShamirBackend::with_unchecked_threshold(3, 2).unwrap(); // n = 3 = t+1
        assert_eq!(
            b.malicious_security(),
            MaliciousSecurity::SemiHonestOnly,
            "n == t+1 carries no RS redundancy → semi-honest-only (no detection claim)"
        );
        // One share more (n = t+2) DOES carry redundancy → detect-and-abort, so the
        // arm boundary is genuinely at t+1, not below it.
        let b2 = ShamirBackend::with_unchecked_threshold(4, 2).unwrap(); // n = 4 = t+2
        assert_eq!(
            b2.malicious_security(),
            MaliciousSecurity::HonestMajorityAbort,
            "n == t+2 has one redundant share → detect-and-abort"
        );
    }

    #[test]
    fn dealer_debug_labels_struct_and_redacts_rng() {
        // The ShamirDealer Debug must stay a non-empty, labelled struct that
        // redacts the live masking RNG (a fmt body replaced by an empty `Ok(())`
        // would drop the redaction and the label). The `contains` checks are
        // absent in an empty-output mutant, so this kills the fmt default-body.
        let b = ShamirBackend::new_seeded(5, 0x0DDD).unwrap();
        let dealer = b.dealer();
        let dbg = format!("{dealer:?}");
        assert!(
            dbg.contains("ShamirDealer"),
            "Debug must name the struct: {dbg}"
        );
        assert!(
            dbg.contains("<live masking RNG>"),
            "Debug must redact the live RNG state: {dbg}"
        );
    }

    #[test]
    fn mac_session_debug_labels_struct_and_redacts_alpha() {
        // The MacSession Debug must stay a non-empty, labelled struct that
        // REDACTS the cleartext session key α (a Debug body replaced by an empty
        // `Ok(())` would silently drop the redaction). The `contains` checks are
        // absent in an empty-output mutant, so this kills the fmt default-body.
        let b = ShamirBackend::new_seeded(5, 0xD00D).unwrap();
        let mut dealer = b.dealer();
        let session = dealer.new_mac_session();
        let dbg = format!("{session:?}");
        assert!(
            dbg.contains("MacSession"),
            "Debug must name the struct: {dbg}"
        );
        assert!(
            dbg.contains("<secret session MAC key"),
            "Debug must carry the α redaction label: {dbg}"
        );
        // The POINT of the redaction is that the cleartext α VALUE is absent, not merely
        // that a label is present: a future Debug impl could print α *and* the label and
        // still pass a label-only check. Capture α's own Debug rendering and assert it is
        // NOT a substring of the session Debug output, so the redaction property is pinned.
        let alpha_dbg = format!("{:?}", session.alpha_for_test());
        assert!(
            !dbg.contains(&alpha_dbg),
            "Debug must NOT leak the cleartext α value {}: {}",
            alpha_dbg,
            dbg
        );
    }

    /// The largest accepted input still sums below `p` over all parties; one more is
    /// refused, on both input paths and for every party count, without naming the value.
    #[test]
    fn a_private_input_whose_sum_could_wrap_is_refused() {
        for n in [2usize, 3, 4, 5, 7] {
            let backend = ShamirBackend::new_seeded(n, 0x5EED).unwrap();
            let max = (P - 1) / n as u64;
            assert!(max * (n as u64) < P && (max + 1) * (n as u64) >= P);
            let holder = |v: u64| {
                let doc = format!(
                    "@prefix ex: <http://ex/> . \
                     @prefix xsd: <http://www.w3.org/2001/XMLSchema#> . \
                     ex:a ex:salary \"{v}\"^^xsd:integer ."
                );
                Holder::from_rdf("a", &doc, "turtle").unwrap()
            };

            let at_max = backend.share_private_input(&holder(max)).unwrap();
            let sum = backend.run_secure(&vec![at_max[0].clone(); n]).unwrap();
            assert_eq!(
                backend.reconstruct(&sum[0]).unwrap().value(),
                max * n as u64,
                "n={n}: the largest inputs sum without wrapping"
            );

            for v in [max + 1, P, P + 5] {
                let h = holder(v);
                for err in [
                    backend.share_private_input(&h).unwrap_err(),
                    backend
                        .share_private_inputs(&h, PRIVATE_SALARY_FRAGMENT)
                        .unwrap_err(),
                ] {
                    let MpcError::Protocol(m) = &err else {
                        panic!("n={n}: expected a protocol error, got {err:?}");
                    };
                    assert!(m.contains("private input exceeds"), "{m}");
                    assert!(!m.contains(&v.to_string()), "the error names the value");
                }
            }
        }
    }

    #[test]
    fn extract_single_integer_shape_and_value_guards() {
        use crate::partial::{HolderId, PartialResult};
        use oxrdf::{Literal, Term, Variable};
        let int = |n: u64| Some(Term::Literal(Literal::from(n as i64)));
        let one_var = || vec![Variable::new("salary").unwrap()];
        let mk = |vars: Vec<Variable>, rows: Vec<Vec<Option<Term>>>| PartialResult {
            holder: HolderId::new("h"),
            vars,
            rows,
        };

        // Happy path: exactly one row, one column, one integer literal → its value.
        // (Pins a non-{0,1} value so a constant-return mutant is caught.)
        assert_eq!(
            extract_single_integer(&mk(one_var(), vec![vec![int(30_000)]])).unwrap(),
            30_000
        );

        // Zero rows and many rows are BOTH protocol errors (the `rows.len() != 1`
        // guard — a `!=`→`==` flip would reject the valid single-row case above).
        assert!(matches!(
            extract_single_integer(&mk(one_var(), vec![])),
            Err(MpcError::Protocol(_))
        ));
        assert!(matches!(
            extract_single_integer(&mk(one_var(), vec![vec![int(1)], vec![int(2)]])),
            Err(MpcError::Protocol(_))
        ));

        // Multi-COLUMN via `vars.len() != 1` alone (single well-formed row) → error.
        assert!(matches!(
            extract_single_integer(&mk(
                vec![Variable::new("a").unwrap(), Variable::new("b").unwrap()],
                vec![vec![int(5), int(6)]]
            )),
            Err(MpcError::Protocol(_))
        ));

        // Multi-COLUMN via the ROW arity alone: vars claims ONE column but the row
        // carries two cells. This is the case the `||` guard (`vars.len() != 1 ||
        // rows[0].len() != 1`) must reject on the RIGHT operand — an `||`→`&&`
        // flip would accept it and silently use only the first cell.
        assert!(matches!(
            extract_single_integer(&mk(one_var(), vec![vec![int(5), int(6)]])),
            Err(MpcError::Protocol(_))
        ));

        // A non-integer literal in the single cell → error, never a guessed value.
        assert!(matches!(
            extract_single_integer(&mk(
                one_var(),
                vec![vec![Some(Term::Literal(Literal::new_simple_literal("hi")))]]
            )),
            Err(MpcError::Protocol(_))
        ));
    }

    // ---- sq-km34.4: the batched MAC-check at open (design §2.5) ----------------
    //
    // The acceptance for this bead is twofold and both halves are MEASURED here:
    //   (a) a SINGLE batched check amortises `|L|·|R|` equality opens — pinned by the
    //       σ-open counter, not by prose;
    //   (b) a tamper anywhere in that batch ABORTS, and aborts *before* any opened
    //       value reaches the caller.
    // The gate tests after them cover the other half of the check: every multiplication
    // operand is verified, in both slots, before anything is opened. The coin itself is
    // tested in `crate::coin`.

    /// Build the `|L|·|R|` authenticated masked products an all-pairs hidden-value join
    /// opens — `[[m_ij]] = [[l_i − r_j]] · [[mask_ij]]`, whose opened `m_ij` is `0`
    /// exactly when the keys match. This is the batch §2.5 has to authenticate in ONE
    /// check; returns the authenticated products alongside the expected match graph.
    fn all_pairs_equality_batch(
        session: &mut MacSession,
        left: &[u64],
        right: &[u64],
    ) -> (Vec<crate::authenticated::AuthenticatedShare>, Vec<bool>) {
        let mut products = Vec::with_capacity(left.len() * right.len());
        let mut expected_match = Vec::with_capacity(left.len() * right.len());
        for &l in left {
            for &r in right {
                let auth_l = session.authenticated_share(Fp::new(l));
                let auth_r = session.authenticated_share(Fp::new(r));
                let diff = crate::authenticated::auth_sub(&auth_l, &auth_r).unwrap();
                let auth_mask = session.authenticated_masks(1).unwrap().remove(0);
                products.push(session.auth_mul(&diff, &auth_mask).unwrap());
                expected_match.push(l == r);
            }
        }
        (products, expected_match)
    }

    /// Corrupt the VALUE sharing into a CONSISTENT degree-`t` sharing of a different
    /// value (shift every share's `y` by δ) while leaving the MAC untouched — the
    /// Hole-2 deviation Reed–Solomon cannot see, which only the IT-MAC catches.
    fn tamper_value(
        av: &crate::authenticated::AuthenticatedShare,
        delta: u64,
    ) -> crate::authenticated::AuthenticatedShare {
        let shifted: Vec<Share> = av
            .value_shares()
            .iter()
            .map(|s| Share {
                x: s.x,
                y: s.y.add(Fp::new(delta)),
            })
            .collect();
        crate::authenticated::AuthenticatedShare::new(shifted, av.mac_shares().to_vec()).unwrap()
    }

    /// **Acceptance (a).** One batched check authenticates all `|L|·|R|` equality opens
    /// with ONE `σ` open, and returns every opened value correctly — while checking the
    /// same values one-at-a-time costs `|L|·|R|` σ opens. That ratio IS the design's
    /// "output: +1 batched check, `O(1)` per opened batch, not per opened value".
    #[test]
    fn batched_mac_check_amortises_all_pairs_equality_opens() {
        let backend = ShamirBackend::new_seeded(5, 0x5121).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();

        // |L| = 6, |R| = 7 ⇒ 42 equality opens; rows 3 and 5 of L match rows in R.
        let left = [10u64, 20, 30, 40, 50, 60];
        let right = [30u64, 31, 32, 33, 34, 35, 50];
        let (products, expected_match) = all_pairs_equality_batch(&mut session, &left, &right);
        assert_eq!(products.len(), left.len() * right.len());
        assert_eq!(session.sigma_opens_for_test(), 0, "no check run yet");

        // ONE call over the WHOLE batch.
        let opened = session.mac_check_and_open(&products).unwrap();
        assert_eq!(
            session.sigma_opens_for_test(),
            1,
            "the whole |L|·|R| batch must share ONE σ open — that is the §2.5/§5 \
             amortisation this bead delivers"
        );

        // The check hands back exactly the values it authenticated, and they carry the
        // real match graph (m_ij == 0 ⇔ l_i == r_j), so the batch was not vacuous.
        assert_eq!(opened.len(), products.len());
        for (idx, (m, &matches)) in opened.iter().zip(expected_match.iter()).enumerate() {
            assert_eq!(
                *m == Fp::zero(),
                matches,
                "pair {idx}: opened masked product must be zero exactly on a key match"
            );
            assert_eq!(
                *m,
                backend.reconstruct(products[idx].value_shares()).unwrap(),
                "pair {idx}: the returned value must be the opened value sharing"
            );
        }

        // The un-amortised alternative: one check per value costs one σ open EACH.
        for p in &products {
            session.mac_check(std::slice::from_ref(p)).unwrap();
        }
        assert_eq!(
            session.sigma_opens_for_test(),
            1 + products.len() as u64,
            "checking the same values one-at-a-time spends |L|·|R| σ opens — the cost \
             the single batched check replaces"
        );
    }

    /// **Acceptance (b).** A tamper on ANY single pair of the `|L|·|R|` batch aborts the
    /// one batched check, and the caller receives NO opened value — the abort happens
    /// before the inconsistent result can be acted on (coZK-2025/1026 discipline).
    #[test]
    fn tamper_anywhere_in_the_batch_aborts_before_any_value_is_returned() {
        let left = [7u64, 8, 9, 10];
        let right = [9u64, 11, 12, 13, 14];
        // Tamper the first, a middle, and the last pair in turn.
        for bad_index in [0usize, 9, left.len() * right.len() - 1] {
            let backend = ShamirBackend::new_seeded(5, 0x7000 + bad_index as u64).unwrap();
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            let (mut products, _) = all_pairs_equality_batch(&mut session, &left, &right);

            // Honest batch passes and yields every value.
            let clean = session.mac_check_and_open(&products).unwrap();
            assert_eq!(clean.len(), products.len());

            products[bad_index] = tamper_value(&products[bad_index], 12345);
            let err = session
                .mac_check_and_open(&products)
                .expect_err("a tampered value in the batch must abort the batched check");
            assert!(
                matches!(err, MpcError::MacCheckFailed { .. }),
                "expected MacCheckFailed at batch index {bad_index}, got {err:?}"
            );
        }
    }

    /// **The random challenge has to be REAL.** Two tampers that cancel — pair `i`
    /// shifted by `+δ` and pair `j` by `−δ` — contribute `−α·(χ_i·δ − χ_j·δ)` to `σ`.
    /// Under an unweighted sum (`χ ≡ 1`) that is identically `0` and the batched check
    /// is FOOLED; under the §2.5 random challenges it is `−α·δ·(χ_i − χ_j) ≠ 0` except
    /// with probability `≈ 1/p`. This is the test that pins `mac_check_and_open` to the
    /// tossed coin rather than to any constant weighting.
    #[test]
    fn cancelling_tampers_are_caught_because_the_challenges_are_random() {
        let left = [4u64, 5, 6];
        let right = [6u64, 7, 8, 9];
        for delta in [1u64, 999, 1 << 40] {
            let backend = ShamirBackend::new_seeded(5, 0xCA11 + delta).unwrap();
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            let (mut products, _) = all_pairs_equality_batch(&mut session, &left, &right);

            // Equal-and-opposite value shifts on two different pairs: their MACs are
            // untouched, so the per-value MAC deficits are exactly +δ·α and −δ·α, which
            // an unweighted check would sum to zero.
            products[2] = tamper_value(&products[2], delta);
            products[7] = tamper_value(&products[7], crate::field::P - delta);

            let err = session
                .mac_check_and_open(&products)
                .expect_err("cancelling tampers must still abort under random challenges");
            assert!(
                matches!(err, MpcError::MacCheckFailed { .. }),
                "expected MacCheckFailed for δ = {delta}, got {err:?}"
            );
        }
    }

    /// The empty batch opens nothing and spends no `σ` open — checking "nothing about
    /// to be opened" must not cost a round, and must not fail closed either.
    #[test]
    fn empty_batch_opens_nothing_and_spends_no_sigma_open() {
        let backend = ShamirBackend::new_seeded(3, 0x0E0E).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        assert!(session.mac_check_and_open(&[]).unwrap().is_empty());
        assert_eq!(session.sigma_opens_for_test(), 0);
    }

    /// The batched IT-MAC refusal carries the batch SIZE and the parameters, and
    /// no opened quantity.
    ///
    /// The opened `σ` is a function of the batch's values and the secret
    /// `α`, so it cannot appear in the refusal. `σ` is unpredictable, so instead
    /// of naming one value this test enumerates every number the detail does
    /// render and requires each to be one of the PUBLIC parameters — which a
    /// rendered field element would not be.
    #[test]
    fn the_batched_mac_check_refusal_renders_no_opened_sigma() {
        let left = [7u64, 8, 9];
        let right = [9u64, 11, 12];
        let backend = ShamirBackend::new_seeded(5, 0x51_6A).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let (mut products, _) = all_pairs_equality_batch(&mut session, &left, &right);
        let batch = products.len();
        products[1] = tamper_value(&products[1], 12_345);

        let err = session.mac_check_and_open(&products).unwrap_err();
        let detail = match &err {
            MpcError::MacCheckFailed { detail } => detail.clone(),
            other => panic!("expected MacCheckFailed, got {:?}", other),
        };
        let text = format!("{} || {:?}", err, err);

        // The tampering delta itself must not survive into the message either.
        assert!(!text.contains("12345"), "{}", text);

        // Every number the detail renders is a public parameter: the operand count (two
        // per product), the batch size, the party count and the threshold. An opened field
        // element is ~61 bits wide and would not be among them.
        let permitted: Vec<String> = [2 * batch, batch, backend.parties(), backend.threshold()]
            .iter()
            .map(|v| v.to_string())
            .collect();
        let mut run = String::new();
        for ch in detail.chars().chain(std::iter::once(' ')) {
            if ch.is_ascii_digit() {
                run.push(ch);
                continue;
            }
            if !run.is_empty() {
                assert!(
                    permitted.contains(&run),
                    "the refusal renders {}, which is not one of the public parameters {:?}; \
                     an opened quantity must not appear: {}",
                    run,
                    permitted,
                    detail
                );
                run.clear();
            }
        }
        assert!(
            detail.contains("non-zero masked σ"),
            "the verdict is still named: {}",
            detail
        );
    }

    // ---- #4153: every multiplication gate is verified on BOTH operands ----------

    /// Shift the honest value of `av` by `delta`, MAC untouched: the state a deviating
    /// party leaves behind when it adds to a value re-sharing.
    fn shifted(
        av: &crate::authenticated::AuthenticatedShare,
        delta: Fp,
    ) -> crate::authenticated::AuthenticatedShare {
        crate::authenticated::AuthenticatedShare::new(
            add_constant(av.value_shares(), delta),
            av.mac_shares().to_vec(),
        )
        .unwrap()
    }

    fn assert_mac_abort<T: std::fmt::Debug>(got: Result<T, MpcError>, what: &str) {
        assert!(
            matches!(got, Err(MpcError::MacCheckFailed { .. })),
            "{what}: expected MacCheckFailed, got {got:?}"
        );
    }

    /// A single corrupted party deviates inside one gate; the wrong product is then fed to
    /// a production `auth_mul` in either operand slot, and only that gate's output is
    /// opened. Every placement and every combination of deviations aborts, including the
    /// second slot, where the output's own MAC matches its wrong value.
    #[test]
    fn a_wrong_product_aborts_from_either_operand_slot() {
        for n in [3usize, 4, 5, 6, 7] {
            for (value_delta, mac_delta) in [(123u64, 0u64), (0, 456), (123, 456)] {
                for second_slot in [false, true] {
                    let backend = ShamirBackend::new_seeded(n, 0x4153 + value_delta).unwrap();
                    let mut dealer = backend.dealer();
                    let mut session = dealer.new_mac_session();
                    let [x, y, z] = [6u64, 7, 8].map(|v| session.authenticated_share(Fp::new(v)));
                    let xy = session
                        .auth_mul_with_both_reduces_tampered_for_test(
                            &x,
                            &y,
                            0,
                            Fp::new(value_delta),
                            Fp::new(mac_delta),
                        )
                        .unwrap();
                    let out = if second_slot {
                        session.auth_mul(&z, &xy).unwrap()
                    } else {
                        session.auth_mul(&xy, &z).unwrap()
                    };
                    assert_mac_abort(
                        session.mac_check_and_open(&[out]),
                        &format!("n={n} δ_v={value_delta} δ_m={mac_delta} second={second_slot}"),
                    );
                }
            }
        }
    }

    /// Whether the check aborts must not depend on the *other* operand's secret value.
    /// With `y = 0` an error in `x` vanishes from the output (`ε·0`), so a check on outputs
    /// alone would pass exactly when `y = 0` and leak that.
    #[test]
    fn the_abort_does_not_depend_on_the_other_operand() {
        for other in [0u64, 1, 99] {
            for second_slot in [false, true] {
                let backend = ShamirBackend::new_seeded(5, 0x5E1F + other).unwrap();
                let mut dealer = backend.dealer();
                let mut session = dealer.new_mac_session();
                let bad = shifted(&session.authenticated_share(Fp::new(4)), Fp::one());
                let other_share = session.authenticated_share(Fp::new(other));
                let out = if second_slot {
                    session.auth_mul(&other_share, &bad).unwrap()
                } else {
                    session.auth_mul(&bad, &other_share).unwrap()
                };
                assert_mac_abort(
                    session.mac_check_and_open(&[out]),
                    &format!("other={other} second={second_slot}"),
                );
            }
        }
    }

    /// A square hands `auth_mul` the same operand twice, and it is still recorded.
    #[test]
    fn a_wrong_operand_of_a_square_aborts() {
        let backend = ShamirBackend::new_seeded(5, 0x50_4A).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let bad = shifted(&session.authenticated_share(Fp::new(4)), Fp::one());
        let square = session.auth_mul(&bad, &bad).unwrap();
        assert_mac_abort(session.mac_check_and_open(&[square]), "square");
    }

    /// Honest chains pass at every party count, odd and even, and open to the right value.
    #[test]
    fn honest_gates_pass_at_every_party_count() {
        for n in 2usize..=9 {
            let backend = ShamirBackend::new_seeded(n, 0x600D + n as u64).unwrap();
            let mut dealer = backend.dealer();
            let mut session = dealer.new_mac_session();
            let [x, y, z] = [6u64, 7, 0].map(|v| session.authenticated_share(Fp::new(v)));
            let xy = session.auth_mul(&x, &y).unwrap();
            let xyy = session.auth_mul(&xy, &y).unwrap();
            let zero = session.auth_mul(&xyy, &z).unwrap();
            assert_eq!(
                session.mac_check_and_open(&[xy, xyy, zero]).unwrap(),
                [42, 294, 0].map(Fp::new),
                "n = {n}"
            );
        }
    }

    /// `mac_check(&[])` verifies the recorded operands. It is not a no-op while a gate is
    /// unverified, and it is free once they all are.
    #[test]
    fn the_empty_check_still_verifies_recorded_gates() {
        let backend = ShamirBackend::new_seeded(5, 0xE0E0).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let x = session.authenticated_share(Fp::new(3));
        session.auth_mul(&x, &x).unwrap();
        session.mac_check(&[]).unwrap();
        assert_eq!(session.sigma_opens_for_test(), 1);
        session.mac_check(&[]).unwrap();
        assert_eq!(session.sigma_opens_for_test(), 1, "nothing left to verify");

        session.auth_mul(&x, &shifted(&x, Fp::one())).unwrap();
        assert_mac_abort(session.mac_check(&[]), "gate-only check");
    }

    /// Parties 1 and 2 of 5 (`t = 2`) shift their shares by a multiple of
    /// `(x − 4)(x − 5)`, which vanishes at parties 4 and 5, so that the error-correcting open
    /// accepts `target` and blames honest party 3.
    fn steer_to(shares: &[Share], target: Fp) -> Vec<Share> {
        let truth = crate::robust::reconstruct_strict(shares, 2).unwrap();
        let c = target.sub(truth).mul(Fp::new(20).inv());
        let mut lying = shares.to_vec();
        lying[0].y = lying[0].y.add(c.mul(Fp::new(12)));
        lying[1].y = lying[1].y.add(c.mul(Fp::new(6)));
        assert_eq!(
            crate::robust::reconstruct_robust(&lying, 2).unwrap(),
            target,
            "the correcting open is steered"
        );
        lying
    }

    /// The check fails, and two parties lie so that `s·σ` would open as zero.
    #[test]
    fn lies_about_the_masked_sigma_cannot_pass_a_failing_check() {
        let backend = ShamirBackend::new_seeded(5, 0x4153_5160).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let bad = shifted(&session.authenticated_share(Fp::new(4)), Fp::one());
        session.lie = Some((OpenSite::MaskedSigma, |s| steer_to(s, Fp::zero())));
        assert!(matches!(
            session.mac_check_and_open(&[bad]),
            Err(MpcError::Tampered { .. })
        ));
    }

    /// The check passes, and two parties lie only at the open that follows, to flip a `0`
    /// to a `1`. The value is not returned, and the session is dead.
    #[test]
    fn a_lie_at_the_final_open_kills_the_session() {
        let backend = ShamirBackend::new_seeded(5, 0x4153_000F).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let verdict = session.authenticated_share(Fp::zero());
        session.lie = Some((OpenSite::Value, |s| steer_to(s, Fp::one())));
        assert!(matches!(
            session.mac_check_and_open(std::slice::from_ref(&verdict)),
            Err(MpcError::Tampered { .. })
        ));
        session.lie = None;
        assert!(
            matches!(
                session.mac_check_and_open(&[verdict]),
                Err(MpcError::Protocol(m)) if m.contains("aborted")
            ),
            "an honest retry must be refused"
        );
    }

    /// Each check of a session binds its coin to a fresh index.
    #[test]
    fn successive_checks_bind_successive_indices() {
        let backend = ShamirBackend::new_seeded(3, 0x1DE).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let x = session.authenticated_share(Fp::new(3));
        for index in 0..3 {
            session.mac_check(std::slice::from_ref(&x)).unwrap();
            assert_eq!(session.last_check_for_test().check_index, index);
        }
    }

    /// An abort is final. Otherwise a caller could drop the bad gate and check again.
    #[test]
    fn an_aborted_session_refuses_everything() {
        let backend = ShamirBackend::new_seeded(5, 0xDEAD).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let good = session.authenticated_share(Fp::new(3));
        session.auth_mul(&good, &shifted(&good, Fp::one())).unwrap();
        assert_mac_abort(session.mac_check(&[]), "first check");

        let dead = |e: MpcError| matches!(e, MpcError::Protocol(m) if m.contains("aborted"));
        assert!(dead(session.mac_check(&[]).unwrap_err()));
        assert!(dead(
            session
                .mac_check_and_open(std::slice::from_ref(&good))
                .unwrap_err()
        ));
        assert!(dead(session.auth_mul(&good, &good).unwrap_err()));
    }

    /// Two corrupted parties of five make a gate use `v + δ`, then lie about their shares
    /// when the check opens its masked combination. The error-correcting open would settle
    /// on `v`, blame an honest party, and pass the check. The strict open aborts.
    #[test]
    fn coordinated_lies_at_the_check_cannot_cancel_a_deviation() {
        let backend = ShamirBackend::new_seeded(5, 0x7E11).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let honest = session.authenticated_share(Fp::new(1000));

        // q(x) = (x − 4)(x − 5) vanishes at parties 4 and 5 and has q(0) = 20. Every party
        // holds v + 20; parties 1 and 2 then report v + 20 − q(x).
        let mut lying = add_constant(honest.value_shares(), Fp::new(20));
        lying[0].y = lying[0].y.sub(Fp::new(12));
        lying[1].y = lying[1].y.sub(Fp::new(6));
        let corrected = crate::robust::reconstruct_robust_attributed(&lying, 2).unwrap();
        assert_eq!(
            (corrected.secret, corrected.cheaters),
            (Fp::new(1000), vec![3]),
            "the correcting open hides the deviation and blames honest party 3"
        );

        // The combination is linear, so the lie survives the random coefficient.
        session.pending.push(
            crate::authenticated::AuthenticatedShare::new(lying, honest.mac_shares().to_vec())
                .unwrap(),
        );
        assert!(matches!(
            session.mac_check(&[]),
            Err(MpcError::Tampered { .. })
        ));
        assert!(session.mac_check(&[]).is_err(), "and the session is dead");
    }

    /// Neither open of the check reveals what it combines: `W` carries the one-time mask
    /// `ρ`, and a failing check shows `s·σ`, not `σ`.
    #[test]
    fn the_checks_two_opens_are_masked() {
        let backend = ShamirBackend::new_seeded(5, 0x3A5C).unwrap();
        let mut dealer = backend.dealer();
        let mut session = dealer.new_mac_session();
        let alpha = session.alpha_for_test();
        let (x, y) = (Fp::new(5), Fp::new(9));
        let auth_x = session.authenticated_share(x);
        let auth_y = session.authenticated_share(y);

        // Honest: W is not Σ χ_j·v_j, and the second open is zero.
        session.auth_mul(&auth_x, &auth_y).unwrap();
        session.mac_check(&[]).unwrap();
        let check = session.last_check_for_test();
        assert_eq!(check.chis.len(), 2, "one coefficient per operand");
        let unmasked = check.chis[0].mul(x).add(check.chis[1].mul(y));
        assert_ne!(check.masked_combination, unmasked);
        assert_eq!(check.masked_sigma, Fp::zero());

        // Tampered: σ = −α·χ_2·δ, and that is not what gets opened.
        let delta = Fp::new(77);
        session.auth_mul(&auth_x, &shifted(&auth_y, delta)).unwrap();
        assert_mac_abort(session.mac_check(&[]), "tampered operand");
        let check = session.last_check_for_test();
        let sigma = alpha.mul(check.chis[1]).mul(delta).neg();
        assert_ne!(check.masked_sigma, Fp::zero());
        assert_ne!(check.masked_sigma, sigma);
    }
}

#[cfg(test)]
mod input_randomness_seam_tests {
    //! Issue #6117 — `ShamirBackend`'s `share_private_input` /
    //! `share_private_inputs` share each holder's own input through
    //! [`DistributedRandomness::vss_own_input`] instead of the dealer's inherent
    //! `share` / `share_batch`. These tests pin that the single-dealer simulation
    //! draws exactly what it drew before the routing, that every drawn sharing is
    //! shape-checked, that a mismatched source is refused, and that PRSS fails
    //! closed wherever a holder's own input must be shared.
    use super::*;
    use crate::prss::PrssRandomness;
    use crate::randomness::test_sources::{
        fingerprint, MalformedSource, MisreportedThresholdSource, RecordingSource, SeamMethod,
        ALL_MALFORMATIONS, SHAPE_REFUSAL,
    };

    const PFX: &str =
        "@prefix ex: <http://ex/> . @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

    /// The refusal [`require_source_matches`] raises (distinct from the
    /// `degree_reduce` source-metadata wording).
    const MISMATCH_REFUSAL: &str = "its sharings would not compose with the backend's";

    fn ys(shares: &[Share]) -> Vec<u64> {
        shares.iter().map(|s| s.y.value()).collect()
    }

    /// One holder with a single private salary.
    fn alice() -> Holder {
        Holder::from_rdf(
            "alice",
            &format!("{PFX} ex:alice ex:salary \"30000\"^^xsd:integer ."),
            "turtle",
        )
        .unwrap()
    }

    /// One holder with a three-row private salary column, written out of order.
    fn carol() -> Holder {
        Holder::from_rdf(
            "carol",
            &format!(
                "{PFX} ex:c1 ex:salary \"3000\"^^xsd:integer . \
                 ex:c2 ex:salary \"1000\"^^xsd:integer . \
                 ex:c3 ex:salary \"2000\"^^xsd:integer ."
            ),
            "turtle",
        )
        .unwrap()
    }

    const ALICE_SHARES: [u64; 5] = [
        1606465044617305249,
        1533016203182391891,
        2085496484908983877,
        958062880583387256,
        456558399419295979,
    ];

    const CAROL_SHARES: [[u64; 5]; 3] = [
        [
            1922808052408219915,
            1327709945659297389,
            520548688966927373,
            1807167291544803818,
            575879734965538822,
        ],
        [
            829040081727767092,
            755772935678597082,
            2086041571066185921,
            208159969463145707,
            2039657158510558293,
        ],
        [
            6742955469608262,
            2216350876204757014,
            2017137743778061354,
            1714946567403215233,
            1309777347080218651,
        ],
    ];

    /// Pinned from the PRE-ROUTING code (`dealer.share` / `dealer.share_batch`),
    /// captured by logging every dealer draw on the unmodified code. The public
    /// entry points pin the returned sharings; the `*_through` calls on an
    /// explicit dealer add a WITNESS `draw_fp()` that pins how many draws the
    /// sharing consumed (captured by replaying the logged draw sequence on a
    /// fresh dealer from the same seed).
    #[test]
    fn seeded_private_inputs_draw_exactly_what_the_dealer_drew_before_the_seam() {
        let b = ShamirBackend::new_seeded(5, 0x5A1A1).unwrap();
        let single = b.share_private_input(&alice()).unwrap();
        assert_eq!(single.len(), 1);
        assert_eq!(ys(&single[0]), ALICE_SHARES);
        assert_eq!(b.reconstruct(&single[0]).unwrap(), Fp::new(30_000));
        let mut dealer = b.dealer();
        let through = b
            .share_private_input_through(&mut dealer, &alice())
            .unwrap();
        assert_eq!(through, single);
        assert_eq!(dealer.draw_fp().value(), 1946019565462006310);

        let b = ShamirBackend::new_seeded(5, 0x5A1A2).unwrap();
        let batch = b
            .share_private_inputs(&carol(), PRIVATE_SALARY_FRAGMENT)
            .unwrap();
        assert_eq!(
            batch.iter().map(|s| ys(s)).collect::<Vec<_>>(),
            CAROL_SHARES
        );
        let mut dealer = b.dealer();
        let through = b
            .share_private_inputs_through(&mut dealer, &carol(), PRIVATE_SALARY_FRAGMENT)
            .unwrap();
        assert_eq!(through, batch);
        assert_eq!(dealer.draw_fp().value(), 96461686898578364);
    }

    /// Without a dealer the inputs are the same, and so is the bound on them.
    #[test]
    fn inputs_shared_without_a_dealer_have_the_same_values_and_bound() {
        use crate::coin_toss::CoinTossRandomness;
        let b = ShamirBackend::new(5).unwrap();
        let mut source = CoinTossRandomness::new(5).unwrap();
        let single = b
            .share_private_input_through(&mut source, &alice())
            .unwrap();
        assert_eq!(b.reconstruct(&single[0]).unwrap(), Fp::new(30_000));
        let column: Vec<Fp> = b
            .share_private_inputs_through(&mut source, &carol(), PRIVATE_SALARY_FRAGMENT)
            .unwrap()
            .iter()
            .map(|s| b.reconstruct(s).unwrap())
            .collect();
        assert_eq!(column, [1000, 2000, 3000].map(Fp::new));

        for (value, ok) in [((P - 1) / 5, true), ((P - 1) / 5 + 1, false)] {
            let holder = Holder::from_rdf(
                "dora",
                &format!("{PFX} ex:dora ex:salary \"{value}\"^^xsd:integer ."),
                "turtle",
            )
            .unwrap();
            let got = b.share_private_input_through(&mut source, &holder);
            assert_eq!(got.is_ok(), ok, "{value}");
        }
    }

    /// The COMPLETE draw transcript — every seam call, in order, with every `y`
    /// it returned — folded into the order-sensitive fingerprint. Captured on the
    /// pre-routing code by mapping each logged `share` to a `vss_own_input`
    /// entry. Re-ordering the rows' sharings changes it.
    #[test]
    fn seeded_private_input_transcripts_are_pinned() {
        let b = ShamirBackend::new_seeded(5, 0x5A1A1).unwrap();
        let mut rec = RecordingSource::new(b.dealer());
        b.share_private_input_through(&mut rec, &alice()).unwrap();
        assert_eq!(rec.log.len(), 1);
        assert!(rec.log.iter().all(|(m, _)| *m == "vss_own_input"));
        assert_eq!(fingerprint(&rec.log), 0x4e1b_bde1_ce5c_0f02);

        let b = ShamirBackend::new_seeded(5, 0x5A1A2).unwrap();
        let mut rec = RecordingSource::new(b.dealer());
        b.share_private_inputs_through(&mut rec, &carol(), PRIVATE_SALARY_FRAGMENT)
            .unwrap();
        assert_eq!(rec.log.len(), 3);
        assert!(rec.log.iter().all(|(m, _)| *m == "vss_own_input"));
        assert_eq!(fingerprint(&rec.log), 0x21f0_fc40_e0c0_941c);
    }

    /// Every input sharing is shape-checked where it is consumed: corrupting
    /// exactly ONE `vss_own_input` draw (the single input, or any one of the three
    /// rows) must be refused by the shape check itself.
    #[test]
    fn malformed_input_sharings_are_refused_at_every_consumption_site() {
        let b = ShamirBackend::new_seeded(5, 0x5A1A3).unwrap();
        for how in ALL_MALFORMATIONS {
            for (label, skip, batched) in [
                ("single input", 0, false),
                ("row 0", 0, true),
                ("row 1", 1, true),
                ("row 2", 2, true),
            ] {
                let mut src = MalformedSource::new(b.dealer(), SeamMethod::VssOwnInput, skip, how);
                let outcome = if batched {
                    b.share_private_inputs_through(&mut src, &carol(), PRIVATE_SALARY_FRAGMENT)
                } else {
                    b.share_private_input_through(&mut src, &alice())
                };
                match outcome {
                    Err(MpcError::Protocol(m)) => {
                        assert!(
                            m.contains(SHAPE_REFUSAL),
                            "{label}, {how:?}: wrong check: {m}"
                        )
                    }
                    other => panic!("{label}, {how:?}: must fail closed, got {other:?}"),
                }
                assert!(src.fired(), "{label}: the targeted draw never happened");
            }
        }
    }

    /// A source whose `(n, t)` differs from the backend's is refused up front.
    /// The misreported-threshold case is the load-bearing one: its sharings have
    /// the canonical SHAPE, so only the source-match check can catch it.
    #[test]
    fn a_mismatched_source_is_refused_before_any_draw() {
        let b = ShamirBackend::new_seeded(5, 0x5A1A4).unwrap();
        for t in [0, 1, 3] {
            for batched in [false, true] {
                let mut src = MisreportedThresholdSource {
                    inner: b.dealer(),
                    t,
                };
                let outcome = if batched {
                    b.share_private_inputs_through(&mut src, &carol(), PRIVATE_SALARY_FRAGMENT)
                } else {
                    b.share_private_input_through(&mut src, &alice())
                };
                match outcome {
                    Err(MpcError::Protocol(m)) => assert!(
                        m.contains(MISMATCH_REFUSAL),
                        "t={t}, batched={batched}: wrong check: {m}"
                    ),
                    other => panic!("t={t}, batched={batched}: must fail closed, got {other:?}"),
                }
            }
        }
        // A source for a different party count is refused before it is drawn from.
        let other = ShamirBackend::new_seeded(3, 0x5A1A4).unwrap();
        for batched in [false, true] {
            let mut rec = RecordingSource::new(other.dealer());
            let outcome = if batched {
                b.share_private_inputs_through(&mut rec, &carol(), PRIVATE_SALARY_FRAGMENT)
            } else {
                b.share_private_input_through(&mut rec, &alice())
            };
            assert!(
                matches!(&outcome, Err(MpcError::Protocol(m)) if m.contains(MISMATCH_REFUSAL)),
                "batched={batched}: got {outcome:?}"
            );
            assert!(
                rec.log.is_empty(),
                "batched={batched}: drew before refusing"
            );
        }
    }

    /// PRSS generates correlated randomness; it does not verifiably share a
    /// holder's own input. Every non-empty input sharing must therefore fail
    /// closed with PRSS's own `NotYetImplemented` — never an unverified sharing —
    /// while an empty batch (no row to share) is the one draw-free shape.
    #[test]
    fn prss_fails_closed_on_private_input_sharing() {
        let b = ShamirBackend::new(5).unwrap();
        let mut prss = PrssRandomness::with_simulated_setup(5).unwrap();
        assert!(matches!(
            b.share_private_input_through(&mut prss, &alice()),
            Err(MpcError::NotYetImplemented { .. })
        ));
        assert!(matches!(
            b.share_private_inputs_through(&mut prss, &carol(), PRIVATE_SALARY_FRAGMENT),
            Err(MpcError::NotYetImplemented { .. })
        ));
        let none = Holder::from_rdf(
            "none",
            &format!("{PFX} ex:n ex:name \"nobody\" ."),
            "turtle",
        )
        .unwrap();
        assert_eq!(
            b.share_private_inputs_through(&mut prss, &none, PRIVATE_SALARY_FRAGMENT)
                .unwrap(),
            Vec::<ShareVec>::new()
        );
    }

    /// Refusals on the private-input extraction path name the KIND of the
    /// offending binding, never its value.
    ///
    /// The rejected binding IS the holder's private input, and an error string
    /// travels further than the value it describes. Each case below uses a
    /// distinctive, searchable value and asserts it appears in neither the
    /// `Display` nor the `Debug` rendering of the error.
    #[test]
    fn private_input_refusals_name_the_kind_and_not_the_value() {
        use crate::partial::{HolderId, PartialResult};
        use oxrdf::{Literal, NamedNode, Term, Variable};

        let one_row = |slot: Option<Term>| PartialResult {
            holder: HolderId::new("h"),
            vars: vec![Variable::new("salary").unwrap()],
            rows: vec![vec![slot]],
        };
        let shown = |e: &MpcError| format!("{} || {:?}", e, e);

        // (a) A literal that is not a u64. This path reports the integer-parse
        // failure, whose rendering never includes the input; the assertion keeps
        // it that way, so the lexical form cannot be added back.
        let err = extract_single_integer(&one_row(Some(Term::Literal(
            Literal::new_simple_literal("SALARY-987654321"),
        ))))
        .unwrap_err();
        let text = shown(&err);
        assert!(
            !text.contains("987654321") && !text.contains("SALARY"),
            "the rejected lexical form must not be rendered: {}",
            text
        );
        assert!(text.contains("not a u64 integer"), "{}", text);

        // (b) A non-literal term: the IRI is the private value.
        let err = extract_single_integer(&one_row(Some(Term::NamedNode(
            NamedNode::new("http://ex/secret-patient-77777").unwrap(),
        ))))
        .unwrap_err();
        let text = shown(&err);
        assert!(
            !text.contains("77777") && !text.contains("secret-patient"),
            "the rejected term must not be rendered: {}",
            text
        );
        assert!(
            text.contains("got an IRI"),
            "the kind is named instead: {}",
            text
        );

        // (c) An unbound binding is named as such.
        let err = extract_single_integer(&one_row(None)).unwrap_err();
        assert!(shown(&err).contains("unbound binding"), "{:?}", err);

        // (d) The batched path follows the same rule, on both its branches.
        let batch = |slots: Vec<Option<Term>>| PartialResult {
            holder: HolderId::new("h"),
            vars: vec![Variable::new("salary").unwrap()],
            rows: slots.into_iter().map(|s| vec![s]).collect(),
        };
        let err = extract_integer_vector(&batch(vec![
            Some(Term::Literal(Literal::from(7i64))),
            Some(Term::Literal(Literal::new_simple_literal("ROW-123454321"))),
        ]))
        .unwrap_err();
        let text = shown(&err);
        // Same as (a): the parse-failure branch names no value.
        assert!(
            !text.contains("123454321") && !text.contains("ROW-"),
            "{}",
            text
        );
        let err = extract_integer_vector(&batch(vec![Some(Term::NamedNode(
            NamedNode::new("http://ex/row-888888").unwrap(),
        ))]))
        .unwrap_err();
        let text = shown(&err);
        assert!(!text.contains("888888"), "{}", text);
        assert!(text.contains("got an IRI"), "{}", text);
    }
}
