// sq-1vt: cryptographically-secure masking RNG for the Shamir backend.
//! Randomness for secret-sharing / masking — the security-critical RNG seam.
//!
//! ## Why this module exists (sq-1vt, a real confidentiality weakness)
//!
//! Shamir secret sharing hides a secret behind a degree-`t` polynomial whose
//! *free coefficients are random*, and the circuit-PSI equality test hides the
//! key difference behind a *random nonzero mask*. The whole information-theoretic
//! hiding argument (any `<= t` shares are independent of the secret; the opened
//! product `m = d·r` leaks nothing about `d` beyond `d == 0`) assumes those
//! coefficients / masks are **unpredictable**. If they come from a deterministic,
//! seedable, non-cryptographic PRNG (e.g. SplitMix64), an adversary who learns or
//! guesses the seed/state can reconstruct every mask and every share — collapsing
//! confidentiality. **Masking randomness MUST come from a CSPRNG.**
//!
//! ## The seam: [`MpcRng`]
//!
//! The backend draws masking field elements through the [`MpcRng`] trait, not a
//! concrete RNG. There are exactly two implementors and they are NOT
//! interchangeable by accident:
//!
//! - [`SecureRng`] — the **production / default** masking RNG: ChaCha20 (the RustCrypto
//!   `chacha20` crate) keyed with OS entropy (`getrandom::fill`). This is what the real
//!   protocol uses and the only RNG reachable from the default
//!   [`crate::shamir::ShamirBackend::new`] constructor. Its key and buffered output are
//!   overwritten on drop: see the note on [`SecureRng`].
//! - `InsecureTestRng` (`#[cfg(any(test, feature = "insecure-test-rng"))]`,
//!   so not an intra-doc link in default builds) — a **deterministic, seedable
//!   SplitMix64** PRNG for
//!   reproducible tests/benchmarks ONLY. It is gated behind
//!   `#[cfg(any(test, feature = "insecure-test-rng"))]` so it cannot be
//!   constructed from a normal (non-test, default-feature) build. Its name
//!   carries the warning; there is no way to wire it into the real masking path
//!   without opting into the `insecure-test-rng` feature.
//!
//! ## Uniform field sampling (no modulo bias)
//!
//! Field elements must be **uniform over `F_p`** for the hiding argument to hold;
//! a skewed distribution leaks information about the secret. `Fp::new(raw_u64)`
//! reduces by `% P`, which is *biased* when `raw_u64` ranges over all of
//! `[0, 2^64)` (the residues `[0, 2^64 mod P)` are over-represented). With
//! `p = 2^61 - 1` we instead **rejection-sample**: take the low 61 bits of a
//! fresh `u64` (a value in `[0, 2^61)`) and reject the single value `2^61 - 1`
//! (`== P`, which is not a canonical residue), re-drawing on rejection. Rejection
//! probability is `1/2^61`, so this is effectively constant-time in expectation
//! and the result is *exactly* uniform over `{0, 1, …, P-1}`. See [`next_fp`].
//!
//! [`next_fp`]: MpcRng::next_fp

use crate::field::{Fp, P};
use chacha20::rand_core::{Rng, SeedableRng};
use chacha20::ChaCha20Rng;

// `chacha20` implements this marker, and the scrub behind it, only with its `zeroize` feature.
// Both users of the generator, `SecureRng` and `prss`, rely on it.
const _: () = {
    const fn scrubbed_on_drop<T: zeroize::ZeroizeOnDrop>() {}
    scrubbed_on_drop::<ChaCha20Rng>()
};

/// Source of randomness for the masking / secret-sharing path.
///
/// Implementors yield uniform field elements over `F_p`. The trait exists so the
/// security-critical [`SecureRng`] (CSPRNG) is the production default while a
/// deterministic `InsecureTestRng` (test-gated, so not an intra-doc link) stays
/// available for reproducible tests —
/// without the two being silently swappable in the real protocol (the insecure
/// impl is `cfg`-gated out of normal builds).
pub trait MpcRng {
    /// Fill `dest` with the next raw random bytes. Implementors back this with a
    /// CSPRNG (production) or a deterministic PRNG (test-only).
    fn next_u64(&mut self) -> u64;

    /// Draw one field element **uniformly** over `F_p` (rejection-sampled to
    /// avoid the modulo bias of `Fp::new(raw_u64)` — see the module note). This
    /// is the method the dealer uses for masking coefficients and the equality
    /// test uses for its nonzero mask.
    fn next_fp(&mut self) -> Fp {
        // Low 61 bits → value in [0, 2^61). Reject the single non-canonical
        // value 2^61-1 (== P). Everything in [0, P) is equally likely.
        const MASK_61: u64 = (1u64 << 61) - 1; // == P
        loop {
            let candidate = self.next_u64() & MASK_61;
            if candidate < P {
                // candidate is already canonical in [0, P); Fp::new is a no-op
                // reduce but we route through it to keep Fp's invariant explicit.
                return Fp::new(candidate);
            }
            // candidate == P (probability 1/2^61): re-draw. Loop is the exact,
            // bias-free path; we do not fall back to `% P`.
        }
    }

    /// Draw a **nonzero** field element uniformly over `F_p \ {0}`. The equality
    /// test's mask must be nonzero (masking by zero would open `m = 0` even for
    /// unequal keys → a false match). Re-draws on the `1/p` chance of zero.
    fn next_nonzero_fp(&mut self) -> Fp {
        loop {
            let v = self.next_fp();
            if v != Fp::zero() {
                return v;
            }
        }
    }
}

/// **Production / default masking RNG.** A ChaCha20 CSPRNG seeded from OS
/// entropy. This is the only RNG the default [`crate::shamir::ShamirBackend::new`]
/// constructor uses — the real protocol's masks and Shamir coefficients are
/// unpredictable (resolves sq-1vt for the masking path).
///
/// Not `Clone`: a CSPRNG state must not be duplicated (cloning would reuse the
/// same mask stream across two "dealers"). When the backend needs a fresh dealer
/// it *re-seeds* a brand-new `SecureRng` from the OS, never copies state.
///
/// # Secret-memory hygiene (sq-u8a8 / sq-19ej / sq-it50, from the side-channel analysis CR-G5)
/// The seed, the key and the buffered output are secret: they predict every mask and Shamir
/// coefficient. `SecureRng` redacts its [`Debug`], forbids [`Clone`], and overwrites them:
///
/// - **The seed buffer.** [`from_os`](SecureRng::from_os) reads the 32-byte seed into a
///   [`zeroize::Zeroizing`] buffer, which is wiped when the constructor returns.
/// - **The generator.** The `zeroize` feature of the `chacha20` crate overwrites its 16-word
///   state (key, block counter and nonce) and its output buffer on drop. This module does not
///   compile without that feature.
///
/// The values that the block function holds in registers or on the stack while it runs are not
/// scrubbed. From them and the output of the same block, the key can be computed.
///
/// The nonce is always zero. That is safe because each generator has a fresh key and produces
/// one stream; it is not a cipher for messages.
pub struct SecureRng {
    inner: ChaCha20Rng,
}

impl SecureRng {
    /// Build a fresh CSPRNG seeded from operating-system entropy
    /// (`getrandom`). Panics only if the OS entropy source fails irrecoverably,
    /// which is the correct behaviour for a security-critical seed: we must NOT
    /// silently continue with predictable randomness.
    ///
    /// The seed buffer is wiped when this function returns, and the generator that absorbs a
    /// copy of it is wiped on drop.
    pub fn from_os() -> Self {
        // Pull the ChaCha seed into a sparq-owned buffer we CAN scrub. `Zeroizing`
        // wipes `seed` on scope exit (incl. on an unwind), so the sparq-held seed
        // secret never lingers on the stack.
        let mut seed = zeroize::Zeroizing::new([0u8; 32]);
        // sq-8xug: draw the seed straight from the OS CSPRNG via
        // `getrandom::fill`. `rand_core` 0.10 removed `OsRng`, so the prior
        // `rand_chacha::rand_core::OsRng::try_fill_bytes` path no longer exists;
        // `getrandom` is the underlying OS-entropy source that `OsRng` wrapped.
        // It surfaces a hard OS-entropy failure as an error instead of silently
        // degrading to a weak/known seed (which would reintroduce sq-1vt).
        // Panicking on that failure is intended for a security seed.
        getrandom::fill(seed.as_mut())
            .expect("OS entropy source failed while seeding the masking CSPRNG (sq-1vt)");
        SecureRng {
            inner: ChaCha20Rng::from_seed(*seed),
        }
    }
}

impl Default for SecureRng {
    fn default() -> Self {
        Self::from_os()
    }
}

impl std::fmt::Debug for SecureRng {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print CSPRNG internal state.
        f.debug_struct("SecureRng")
            .field("inner", &"ChaCha20Rng(<redacted>)")
            .finish()
    }
}

impl MpcRng for SecureRng {
    fn next_u64(&mut self) -> u64 {
        self.inner.next_u64()
    }
}

/// **INSECURE, test/benchmark-only** deterministic SplitMix64 PRNG.
///
/// Gated behind `#[cfg(any(test, feature = "insecure-test-rng"))]` so it cannot
/// be constructed from a normal default build — the real masking path is
/// physically unable to reach it without opting into the `insecure-test-rng`
/// feature. Used so the in-process multi-party SIMULATION and its differential /
/// stress tests are reproducible from a fixed seed. **No security is claimed**;
/// a deterministic PRNG makes shares predictable and would break confidentiality
/// in a real deployment (the very weakness sq-1vt fixes).
#[cfg(any(test, feature = "insecure-test-rng"))]
#[derive(Debug, Clone)]
pub struct InsecureTestRng {
    state: u64,
}

#[cfg(any(test, feature = "insecure-test-rng"))]
impl InsecureTestRng {
    /// New deterministic PRNG from a fixed seed (reproducible simulation). The
    /// name is the warning: this is NOT for the real masking path.
    pub fn new(seed: u64) -> Self {
        InsecureTestRng { state: seed }
    }
}

#[cfg(any(test, feature = "insecure-test-rng"))]
impl MpcRng for InsecureTestRng {
    fn next_u64(&mut self) -> u64 {
        // SplitMix64 (deterministic; simulation/test only).
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        z
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_rng_produces_canonical_field_elements() {
        let mut rng = SecureRng::from_os();
        for _ in 0..10_000 {
            let v = rng.next_fp();
            assert!(v.value() < P, "field element must be canonical in [0, P)");
        }
    }

    #[test]
    fn secure_rng_nonzero_is_never_zero() {
        let mut rng = SecureRng::from_os();
        for _ in 0..10_000 {
            assert_ne!(rng.next_nonzero_fp(), Fp::zero());
        }
    }

    #[test]
    fn secure_rng_two_instances_differ() {
        // Two freshly OS-seeded CSPRNGs must not produce the same stream
        // (probability of collision is cryptographically negligible). This is the
        // unpredictability witness: the masks are not a fixed sequence.
        let mut a = SecureRng::from_os();
        let mut b = SecureRng::from_os();
        let sa: Vec<u64> = (0..16).map(|_| a.next_u64()).collect();
        let sb: Vec<u64> = (0..16).map(|_| b.next_u64()).collect();
        assert_ne!(sa, sb, "two OS-seeded CSPRNGs produced identical streams");
    }

    #[test]
    fn insecure_test_rng_is_deterministic_and_canonical() {
        let mut a = InsecureTestRng::new(0xC0FFEE);
        let mut b = InsecureTestRng::new(0xC0FFEE);
        for _ in 0..1_000 {
            let va = a.next_fp();
            let vb = b.next_fp();
            assert_eq!(va, vb, "same seed must reproduce the same stream");
            assert!(va.value() < P);
        }
    }

    #[test]
    fn secure_rng_from_os_seed_path_still_unpredictable() {
        // sq-19ej: switching from `from_os_rng()` to a scrubbed-seed
        // `from_seed` constructor must NOT change the security property — two
        // freshly OS-seeded instances still produce independent streams. (RNG
        // behaviour is identical; the zeroize is drop-time only.)
        let mut a = SecureRng::from_os();
        let mut b = SecureRng::from_os();
        let sa: Vec<u64> = (0..16).map(|_| a.next_u64()).collect();
        let sb: Vec<u64> = (0..16).map(|_| b.next_u64()).collect();
        assert_ne!(sa, sb, "scrubbed-seed CSPRNGs produced identical streams");
    }

    fn keystream<const N: usize>(rng: &mut ChaCha20Rng) -> [u8; N] {
        let mut out = [0u8; N];
        for word in out.chunks_exact_mut(8) {
            word.copy_from_slice(&rng.next_u64().to_le_bytes());
        }
        out
    }

    /// The generator as the crate uses it, with a zero nonce from block zero: RFC 8439
    /// appendix A.1, test vectors 1 and 2, which are its first two blocks for a zero key.
    #[test]
    fn a_seeded_generator_matches_rfc8439_a_1() {
        let expected: [u8; 128] = [
            0x76, 0xb8, 0xe0, 0xad, 0xa0, 0xf1, 0x3d, 0x90, 0x40, 0x5d, 0x6a, 0xe5, 0x53, 0x86,
            0xbd, 0x28, 0xbd, 0xd2, 0x19, 0xb8, 0xa0, 0x8d, 0xed, 0x1a, 0xa8, 0x36, 0xef, 0xcc,
            0x8b, 0x77, 0x0d, 0xc7, 0xda, 0x41, 0x59, 0x7c, 0x51, 0x57, 0x48, 0x8d, 0x77, 0x24,
            0xe0, 0x3f, 0xb8, 0xd8, 0x4a, 0x37, 0x6a, 0x43, 0xb8, 0xf4, 0x15, 0x18, 0xa1, 0x1c,
            0xc3, 0x87, 0xb6, 0x69, 0xb2, 0xee, 0x65, 0x86, 0x9f, 0x07, 0xe7, 0xbe, 0x55, 0x51,
            0x38, 0x7a, 0x98, 0xba, 0x97, 0x7c, 0x73, 0x2d, 0x08, 0x0d, 0xcb, 0x0f, 0x29, 0xa0,
            0x48, 0xe3, 0x65, 0x69, 0x12, 0xc6, 0x53, 0x3e, 0x32, 0xee, 0x7a, 0xed, 0x29, 0xb7,
            0x21, 0x76, 0x9c, 0xe6, 0x4e, 0x43, 0xd5, 0x71, 0x33, 0xb0, 0x74, 0xd8, 0x39, 0xd5,
            0x31, 0xed, 0x1f, 0x28, 0x51, 0x0a, 0xfb, 0x45, 0xac, 0xe1, 0x0a, 0x1f, 0x4b, 0x79,
            0x4d, 0x6f,
        ];
        let mut rng = ChaCha20Rng::from_seed([0; 32]);
        assert_eq!(keystream(&mut rng), expected);
    }

    /// RFC 8439 sections 2.3.2 and 2.4.2: block 1 for the key `00 01 .. 1f` and two nonces.
    /// The RFC's 96-bit nonce overlaps the high half of this generator's 64-bit counter.
    #[test]
    fn the_block_function_matches_rfc8439() {
        let vectors: [([u32; 3], [u8; 64]); 2] = [
            (
                [0x0900_0000, 0x4a00_0000, 0],
                [
                    0x10, 0xf1, 0xe7, 0xe4, 0xd1, 0x3b, 0x59, 0x15, 0x50, 0x0f, 0xdd, 0x1f, 0xa3,
                    0x20, 0x71, 0xc4, 0xc7, 0xd1, 0xf4, 0xc7, 0x33, 0xc0, 0x68, 0x03, 0x04, 0x22,
                    0xaa, 0x9a, 0xc3, 0xd4, 0x6c, 0x4e, 0xd2, 0x82, 0x64, 0x46, 0x07, 0x9f, 0xaa,
                    0x09, 0x14, 0xc2, 0xd7, 0x05, 0xd9, 0x8b, 0x02, 0xa2, 0xb5, 0x12, 0x9c, 0xd1,
                    0xde, 0x16, 0x4e, 0xb9, 0xcb, 0xd0, 0x83, 0xe8, 0xa2, 0x50, 0x3c, 0x4e,
                ],
            ),
            (
                [0, 0x4a00_0000, 0],
                [
                    0x22, 0x4f, 0x51, 0xf3, 0x40, 0x1b, 0xd9, 0xe1, 0x2f, 0xde, 0x27, 0x6f, 0xb8,
                    0x63, 0x1d, 0xed, 0x8c, 0x13, 0x1f, 0x82, 0x3d, 0x2c, 0x06, 0xe2, 0x7e, 0x4f,
                    0xca, 0xec, 0x9e, 0xf3, 0xcf, 0x78, 0x8a, 0x3b, 0x0a, 0xa3, 0x72, 0x60, 0x0a,
                    0x92, 0xb5, 0x79, 0x74, 0xcd, 0xed, 0x2b, 0x93, 0x34, 0x79, 0x4c, 0xba, 0x40,
                    0xc6, 0x3e, 0x34, 0xcd, 0xea, 0x21, 0x2c, 0x4c, 0xf0, 0x7d, 0x41, 0xb7,
                ],
            ),
        ];
        for (nonce, expected) in vectors {
            let mut rng = ChaCha20Rng::from_seed(std::array::from_fn(|i| i as u8));
            rng.set_stream(u64::from(nonce[2]) << 32 | u64::from(nonce[1]));
            rng.set_word_pos(16 * (u128::from(nonce[0]) << 32 | 1));
            assert_eq!(keystream(&mut rng), expected);
        }
    }

    #[test]
    fn rejection_sampling_covers_the_top_residue() {
        // Sanity: a known SplitMix64 stream still yields canonical elements; the
        // rejection loop never returns P or wraps incorrectly.
        let mut rng = InsecureTestRng::new(1);
        let mut saw_large = false;
        for _ in 0..100_000 {
            let v = rng.next_fp().value();
            assert!(v < P);
            if v > P / 2 {
                saw_large = true;
            }
        }
        assert!(
            saw_large,
            "sampler should reach the upper half of the field"
        );
    }

    /// Hands out a fixed list of raw draws, so a test can place the rare ones.
    struct Scripted(std::vec::IntoIter<u64>);

    impl MpcRng for Scripted {
        fn next_u64(&mut self) -> u64 {
            self.0.next().expect("the sampler drew more than the script holds")
        }
    }

    /// A draw whose low 61 bits are `P` is thrown away. Reducing it to zero instead would
    /// make zero twice as likely as any other element. The top three bits never matter.
    #[test]
    fn a_draw_equal_to_the_modulus_is_redrawn() {
        let mut rng = Scripted(vec![P, u64::MAX, 5, P - 1, 7 << 61 | 9].into_iter());
        assert_eq!(rng.next_fp(), Fp::new(5));
        assert_eq!(rng.next_fp(), Fp::new(P - 1));
        assert_eq!(rng.next_fp(), Fp::new(9));
        assert_eq!(rng.0.len(), 0);
    }

    /// The published SplitMix64 outputs for the seed 1234567. A seeded simulation keeps its
    /// stream only if the mixing steps stay as they are.
    #[test]
    fn insecure_test_rng_is_splitmix64() {
        let mut rng = InsecureTestRng::new(1_234_567);
        let expected = [
            6_457_827_717_110_365_317,
            3_203_168_211_198_807_973,
            9_817_491_932_198_370_423,
            4_593_380_528_125_082_431,
            16_408_922_859_458_223_821,
        ];
        assert_eq!(std::array::from_fn(|_| rng.next_u64()), expected);
    }

    #[test]
    fn secure_rng_debug_says_that_its_state_is_redacted() {
        let rendered = format!("{:?}", SecureRng::from_os());
        assert_eq!(rendered, "SecureRng { inner: \"ChaCha20Rng(<redacted>)\" }");
    }

    #[test]
    fn a_nonzero_draw_skips_zeros_and_the_modulus() {
        let mut rng = Scripted(vec![0, P, 7 << 61, 3, 0].into_iter());
        assert_eq!(rng.next_nonzero_fp(), Fp::new(3));
        assert_eq!(rng.0.len(), 1);
    }
}
