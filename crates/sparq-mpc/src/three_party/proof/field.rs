//! Quadratic extensions. The low word is the constant term. Only the
//! two canonical words of an element appear on the wire.

use chacha20::rand_core::Rng;
use chacha20::ChaCha20Rng;
use rayon::prelude::*;

use super::super::math::{add, reduce, sub, Stream, CHUNK, P};

pub(crate) trait Element: Copy + Eq + Default + Send + Sync + std::fmt::Debug {
    const NAME: &'static [u8];
    const ONE: Self;
    fn add(self, y: Self) -> Self;
    fn sub(self, y: Self) -> Self;
    fn mul(self, y: Self) -> Self;
    fn scale(self, y: u64) -> Self;
    fn dot(x: &[Self], y: &[Self]) -> Self;
    /// Fold into the low half. P uses low + r high, Q uses r low + high.
    fn fold<const REVERSE: bool>(low: &mut [Self], high: &[Self], r: Self);
    fn words(self) -> [u64; 2];
    fn read(lo: u64, hi: u64) -> Option<Self>;
    fn random(rng: &mut ChaCha20Rng) -> Self {
        loop {
            if let Some(x) = Self::sample(rng) {
                return x;
            }
        }
    }
    fn sample(rng: &mut ChaCha20Rng) -> Option<Self>;

    fn draw(stream: &mut Stream, n: usize) -> Vec<Self> {
        let draw = stream.advance();
        let mut out = vec![Self::default(); n];
        out.par_chunks_mut(CHUNK)
            .enumerate()
            .for_each(|(chunk, out)| {
                let mut rng = stream.at(draw, chunk);
                for x in out {
                    *x = Self::random(&mut rng);
                }
            });
        out
    }
}

/// i² = -1. Since p = 3 mod 4, -1 is a nonsquare.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Prime(pub(crate) u64, pub(crate) u64);

// Two products plus one residue fit in 123 bits. After the first
// Mersenne fold the sum is below 3p and fits in an ordinary word.
#[inline]
fn reduce_pair(x: u128) -> u64 {
    debug_assert!(x < 1 << 123);
    let once = (x as u64 & P) + (x >> 61) as u64;
    add(once & P, once >> 61)
}

/// Two unreduced sums. Accumulate at most 64 scaled residues, or
/// 32 full extension products, before reducing. Each term in a lane
/// is at most p² < 2^122, including when a negated zero is p.
#[derive(Clone, Copy, Default)]
pub(crate) struct PrimeSum(u128, u128);

impl PrimeSum {
    #[inline]
    pub(crate) fn add(&mut self, w: Prime, x: u64) {
        debug_assert!(x <= P);
        self.0 += u128::from(w.0) * u128::from(x);
        self.1 += u128::from(w.1) * u128::from(x);
    }

    #[inline]
    pub(crate) fn product(&mut self, Prime(a, b): Prime, Prime(c, d): Prime) {
        let (a, b) = (u128::from(a), u128::from(b));
        self.0 += a * u128::from(c) + b * u128::from(P - d);
        self.1 += a * u128::from(d) + b * u128::from(c);
    }

    #[inline]
    pub(crate) fn finish(self) -> Prime {
        Prime(reduce(self.0), reduce(self.1))
    }
}

impl Prime {
    /// Multiply by a bit without a full subfield product.
    #[inline]
    pub(crate) fn bit(self, bit: u64) -> Self {
        debug_assert!(bit <= 1);
        let mask = 0u64.wrapping_sub(bit);
        Self(self.0 & mask, self.1 & mask)
    }

    /// Multiply by 1 - 2*bit.
    #[inline]
    pub(crate) fn signed(self, bit: u64) -> Self {
        let t = self.bit(bit);
        self.sub(t.add(t))
    }

    /// At most 64 subfield products per component fit before reduction.
    #[inline]
    pub(crate) fn weighted_sum(terms: impl ExactSizeIterator<Item = (Self, u64)>) -> Self {
        assert!(terms.len() <= 64);
        let mut sum = PrimeSum::default();
        for (w, k) in terms {
            sum.add(w, k);
        }
        sum.finish()
    }
}

impl Element for Prime {
    const NAME: &'static [u8] = b"p2";
    const ONE: Self = Self(1, 0);
    #[inline]
    fn add(self, y: Self) -> Self {
        Self(add(self.0, y.0), add(self.1, y.1))
    }
    #[inline]
    fn sub(self, y: Self) -> Self {
        Self(sub(self.0, y.0), sub(self.1, y.1))
    }
    #[inline]
    fn mul(self, y: Self) -> Self {
        let (a, b) = (self.0 as u128, self.1 as u128);
        Self(
            reduce_pair(a * y.0 as u128 + b * (P - y.1) as u128),
            reduce_pair(a * y.1 as u128 + b * y.0 as u128),
        )
    }
    #[inline]
    fn scale(self, y: u64) -> Self {
        // Each product is below p². One fold and a conditional subtraction suffice.
        debug_assert!(y <= P);
        let scale = |x| {
            let z = u128::from(x) * u128::from(y);
            add(z as u64 & P, (z >> 61) as u64)
        };
        Self(scale(self.0), scale(self.1))
    }
    fn dot(x: &[Self], y: &[Self]) -> Self {
        kernel::prime_dot(x, y)
    }

    fn fold<const REVERSE: bool>(low: &mut [Self], high: &[Self], r: Self) {
        kernel::prime_fold::<REVERSE>(low, high, r)
    }

    fn words(self) -> [u64; 2] {
        [self.0, self.1]
    }
    fn read(lo: u64, hi: u64) -> Option<Self> {
        (lo < P && hi < P).then_some(Self(lo, hi))
    }
    fn sample(rng: &mut ChaCha20Rng) -> Option<Self> {
        Self::read(rng.next_u64() & P, rng.next_u64() & P)
    }
}

// Each unreduced component is below 2^123. Sum 32 before reducing.
pub(super) fn prime_dot(x: &[Prime], y: &[Prime]) -> Prime {
    let mut sum = Prime::default();
    for (x, y) in x.chunks(32).zip(y.chunks(32)) {
        let mut group = PrimeSum::default();
        for (&a, &b) in x.iter().zip(y) {
            group.product(a, b);
        }
        sum = sum.add(group.finish());
    }
    sum
}

pub(super) fn prime_fold<const REVERSE: bool>(low: &mut [Prime], high: &[Prime], r: Prime) {
    for (x, &y) in low.iter_mut().zip(high) {
        let (Prime(a, b), Prime(u, v)) = if REVERSE { (*x, y) } else { (y, *x) };
        let (a, b) = (u128::from(a), u128::from(b));
        *x = Prime(
            reduce_pair(a * u128::from(r.0) + b * u128::from(P - r.1) + u128::from(u)),
            reduce_pair(a * u128::from(r.1) + b * u128::from(r.0) + u128::from(v)),
        );
    }
}

/// Reduce by X^64 + X^4 + X^3 + X + 1. Only the four top bits can
/// overflow the first reduction.
#[inline(always)]
fn remainder(lo: u64, hi: u64) -> u64 {
    let carry = (hi >> 63) ^ (hi >> 61) ^ (hi >> 60);
    let x = hi ^ carry;
    lo ^ x ^ (x << 1) ^ (x << 3) ^ (x << 4)
}

/// Multiplication in the binary subfield. Separate the coefficients
/// four bits apart and discard the carries, as in the 63-bit field.
/// The four low bits are taken out first to keep each digit below 16.
#[cfg(any(test, not(all(target_arch = "x86_64", target_feature = "pclmulqdq"))))]
#[inline]
pub(super) fn portable(x: u64, y: u64) -> u128 {
    const NIBBLES: u64 = u64::MAX / 15;
    let mut a = [0; 4];
    let mut b = [0; 4];
    for i in 0..4 {
        a[i] = (x & !15 & (NIBBLES << i)) as u128;
        b[i] = (y & (NIBBLES << i)) as u128;
    }
    let mut z = 0;
    for i in 0..4 {
        let mut digit = 0;
        for j in 0..4 {
            digit ^= a[j] * b[(i + 4 - j) % 4];
        }
        z ^= digit & ((u128::MAX / 15) << i);
        z ^= ((y as u128) << i) & 0u128.wrapping_sub(((x >> i) & 1) as u128);
    }
    z
}

#[cfg(target_arch = "x86_64")]
mod x86;

// Dispatch once for an entire dot product or fold. The intrinsic path
// is available either as a target-specific clone or a static build.
macro_rules! dispatch {
    ($hardware:expr,$portable:expr) => {{
        #[cfg(all(target_arch = "x86_64", not(target_feature = "pclmulqdq")))]
        {
            multiversion::target::match_target! {
                "x86_64+pclmulqdq" => $hardware,
                _ => $portable,
            }
        }
        #[cfg(all(target_arch = "x86_64", target_feature = "pclmulqdq"))]
        {
            $hardware
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            $portable
        }
    }};
}

macro_rules! carryless {
    ($x:expr,$y:expr) => {
        dispatch!(x86::product($x, $y), portable($x, $y))
    };
}

#[inline]
pub(super) fn binary_reduce(z: u128) -> u64 {
    remainder(z as u64, (z >> 64) as u64)
}

#[inline]
#[cfg_attr(
    all(target_arch = "x86_64", not(target_feature = "pclmulqdq")),
    multiversion::multiversion(targets("x86_64+pclmulqdq"))
)]
pub(crate) fn product(x: u64, y: u64) -> u64 {
    binary_reduce(carryless!(x, y))
}

/// U² + U = X^63. X^63 has absolute trace one in the subfield.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Binary(pub(crate) u64, pub(crate) u64);

impl Binary {
    /// Each bit of a 128-column row selects a copy of its weight.
    /// Handle the clipped windows at the edges in the portable kernel.
    pub(crate) fn add_rows(rows: &[u64], weights: &[Self], skip: usize, out: &mut [Self]) {
        if let Ok(full) = <&mut [Self; 128]>::try_from(&mut *out) {
            kernel::window(rows.try_into().unwrap(), weights.try_into().unwrap(), full);
        } else {
            window_part(rows, weights, skip, out);
        }
    }

    /// Pointwise multiplication of a panel by its bin weights.
    pub(crate) fn multiply_assign(x: &mut [Self], y: &[Self]) {
        assert_eq!(x.len(), y.len());
        kernel::multiply(x, y);
    }
}

/// Transpose sixteen independent 4-by-4 bit matrices. Nibble j of
/// result k indexes the subset of four rows at column 4*j+k.
#[inline]
fn transpose_four(a: u64, b: u64, c: u64, d: u64) -> [u64; 4] {
    let swap = |x: u64, y: u64, n: u32, mask: u64| {
        let diff = ((x >> n) ^ y) & mask;
        (x ^ (diff << n), y ^ diff)
    };
    let (a, b) = swap(a, b, 1, u64::MAX / 3);
    let (c, d) = swap(c, d, 1, u64::MAX / 3);
    let (a, c) = swap(a, c, 2, u64::MAX / 5);
    let (b, d) = swap(b, d, 2, u64::MAX / 5);
    [a, b, c, d]
}

pub(super) fn window_part(rows: &[u64], weights: &[Binary], skip: usize, out: &mut [Binary]) {
    let mut sums = [Binary::default(); 16];
    for (j, &weight) in weights.iter().enumerate() {
        for k in 0..1 << j {
            sums[k + (1 << j)] = sums[k].add(weight);
        }
    }
    for word in 0..2 {
        let at = 64 * word;
        let end = skip + out.len();
        if at >= end || at + 64 <= skip {
            continue;
        }
        let packed = transpose_four(rows[word], rows[word + 2], rows[word + 4], rows[word + 6]);
        let start = skip.max(at);
        let tile = &mut out[start - skip..(at + 64).min(end) - skip];
        for (j, block) in tile.chunks_exact_mut(4).enumerate() {
            let shift = start - at + 4 * j;
            for k in 0..4 {
                block[k] = block[k].add(sums[(packed[k] >> shift & 15) as usize]);
            }
        }
    }
}

fn window(rows: &[u64; 8], weights: &[Binary; 4], out: &mut [Binary; 128]) {
    window_part(rows, weights, 0, out);
}

impl Element for Binary {
    const NAME: &'static [u8] = b"b2";
    const ONE: Self = Self(1, 0);
    #[inline]
    fn add(self, y: Self) -> Self {
        Self(self.0 ^ y.0, self.1 ^ y.1)
    }
    #[inline]
    fn sub(self, y: Self) -> Self {
        self.add(y)
    }
    #[inline]
    fn mul(self, y: Self) -> Self {
        binary_mul(self, y)
    }
    #[inline]
    fn scale(self, y: u64) -> Self {
        binary_scale(self, y)
    }
    fn dot(x: &[Self], y: &[Self]) -> Self {
        kernel::binary_dot(x, y)
    }
    fn fold<const REVERSE: bool>(low: &mut [Self], high: &[Self], r: Self) {
        kernel::binary_fold::<REVERSE>(low, high, r);
    }
    fn words(self) -> [u64; 2] {
        [self.0, self.1]
    }
    fn read(lo: u64, hi: u64) -> Option<Self> {
        Some(Self(lo, hi))
    }
    fn sample(rng: &mut ChaCha20Rng) -> Option<Self> {
        Some(Self(rng.next_u64(), rng.next_u64()))
    }
}

#[inline(always)]
fn finish(ac: u128, bd: u128, cross: u128) -> Binary {
    let bd = binary_reduce(bd);
    Binary(
        binary_reduce(ac) ^ remainder(bd << 63, bd >> 1),
        binary_reduce(cross ^ ac),
    )
}

#[cfg_attr(
    all(target_arch = "x86_64", not(target_feature = "pclmulqdq")),
    multiversion::multiversion(targets("x86_64+pclmulqdq"))
)]
fn binary_mul(x: Binary, y: Binary) -> Binary {
    finish(
        carryless!(x.0, y.0),
        carryless!(x.1, y.1),
        carryless!(x.0 ^ x.1, y.0 ^ y.1),
    )
}

#[cfg_attr(
    all(target_arch = "x86_64", not(target_feature = "pclmulqdq")),
    multiversion::multiversion(targets("x86_64+pclmulqdq"))
)]
fn binary_scale(x: Binary, y: u64) -> Binary {
    Binary(
        binary_reduce(carryless!(x.0, y)),
        binary_reduce(carryless!(x.1, y)),
    )
}

#[cfg_attr(
    all(target_arch = "x86_64", not(target_feature = "pclmulqdq")),
    multiversion::multiversion(targets("x86_64+pclmulqdq"))
)]
pub(super) fn multiply(x: &mut [Binary], y: &[Binary]) {
    for (v, &Binary(c, d)) in x.iter_mut().zip(y) {
        let Binary(a, b) = *v;
        *v = finish(carryless!(a, c), carryless!(b, d), carryless!(a ^ b, c ^ d));
    }
}

// Both reductions are linear, so apply them once to the whole dot.
#[cfg_attr(
    all(target_arch = "x86_64", not(target_feature = "pclmulqdq")),
    multiversion::multiversion(targets("x86_64+pclmulqdq"))
)]
fn binary_dot(x: &[Binary], y: &[Binary]) -> Binary {
    dispatch!(x86::dot(x, y), portable_dot(x, y))
}

#[cfg_attr(
    all(target_arch = "x86_64", not(target_feature = "pclmulqdq")),
    multiversion::multiversion(targets("x86_64+pclmulqdq"))
)]
fn binary_fold<const REVERSE: bool>(low: &mut [Binary], high: &[Binary], r: Binary) {
    dispatch!(
        x86::fold::<REVERSE>(low, high, r),
        portable_fold::<REVERSE>(low, high, r)
    )
}

#[cfg(any(test, not(all(target_arch = "x86_64", target_feature = "pclmulqdq"))))]
pub(super) fn portable_dot(x: &[Binary], y: &[Binary]) -> Binary {
    let (mut ac, mut bd, mut cross) = (0, 0, 0);
    for (&Binary(a, b), &Binary(c, d)) in x.iter().zip(y) {
        ac ^= portable(a, c);
        bd ^= portable(b, d);
        cross ^= portable(a ^ b, c ^ d);
    }
    finish(ac, bd, cross)
}

#[cfg(any(test, not(all(target_arch = "x86_64", target_feature = "pclmulqdq"))))]
pub(super) fn portable_fold<const REVERSE: bool>(low: &mut [Binary], high: &[Binary], r: Binary) {
    for (x, &y) in low.iter_mut().zip(high) {
        let (Binary(a, b), offset) = if REVERSE { (*x, y) } else { (y, *x) };
        *x = finish(
            portable(a, r.0),
            portable(b, r.1),
            portable(a ^ b, r.0 ^ r.1),
        )
        .add(offset);
    }
}

// The AVX-512 intrinsics became stable after the workspace MSRV.
// Keep the same portable and PCLMUL kernels available on older Rust.
#[cfg(all(
    target_arch = "x86_64",
    not(target_feature = "pclmulqdq"),
    not(target_feature = "avx512f")
))]
mod lanes;

#[cfg(all(
    target_arch = "x86_64",
    not(target_feature = "pclmulqdq"),
    not(target_feature = "avx512f")
))]
use lanes as kernel;

#[cfg(not(all(
    target_arch = "x86_64",
    not(target_feature = "pclmulqdq"),
    not(target_feature = "avx512f")
)))]
use super::field as kernel;
