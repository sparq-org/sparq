//! Arithmetic modulo `p = 2^61 − 1` on plain words, and expansion of seeds.
//!
//! The binary field uses 63 bits. Other field elements are below [`P`].

use chacha20::rand_core::{Rng, SeedableRng};
use chacha20::ChaCha20Rng;
use rayon::prelude::*;
use sha2::{Digest, Sha256};

pub(crate) use crate::field::P;

/// Words that one thread works on at a time. The random streams are cut at the same places, so
/// the result does not depend on the number of threads.
pub(crate) const CHUNK: usize = 1 << 12;

#[inline(always)]
pub(crate) fn add(a: u64, b: u64) -> u64 {
    let s = a + b;
    s - P * u64::from(s >= P)
}

#[inline(always)]
pub(crate) fn sub(a: u64, b: u64) -> u64 {
    add(a, P - b)
}

/// `x mod p` for any `x`.
#[inline(always)]
pub(crate) fn reduce(x: u128) -> u64 {
    let once = (x & u128::from(P)) + (x >> 61);
    let twice = (once as u64 & P) + ((once >> 61) as u64);
    twice - P * u64::from(twice >= P)
}

#[inline(always)]
pub(crate) fn mul(a: u64, b: u64) -> u64 {
    reduce(u128::from(a) * u128::from(b))
}

/// The low 63 bits represent a polynomial of degree below 63.
pub(crate) const MASK: u64 = u64::MAX >> 1;

/// Multiply in GF(2^63), reducing by x^63 + x + 1.
#[inline]
pub(crate) fn binary_mul(a: u64, b: u64) -> u64 {
    let (a, b) = (u128::from(a), u128::from(b));
    // Space the bits four apart. Remove the low three bits of a first,
    // so at most 15 products contribute to each digit and no carry escapes.
    const EVERY_FOURTH: u128 = u128::MAX / 15;
    let mut product = 0;
    for i in 0..3 {
        product ^= (b << i) & 0u128.wrapping_sub(a >> i & 1);
    }
    for i in 0..4 {
        let left = (a & !7) & (EVERY_FOURTH << i);
        for j in 0..4 {
            let right = b & (EVERY_FOURTH << j);
            product ^= (left * right) & (EVERY_FOURTH << ((i + j) % 4));
        }
    }
    let high = (product >> 63) as u64;
    (product as u64 & MASK) ^ high ^ (high << 1)
}

/// The part of `Σ x·y` that one party computes: `x_i·y_i + x_i·y_{i+1} + x_{i+1}·y_i`, summed.
/// The slices have equal lengths.
#[inline]
pub(crate) fn cross_sum(xa: &[u64], xb: &[u64], ya: &[u64], yb: &[u64]) -> u64 {
    let mut total = 0u64;
    for (((xa, xb), ya), yb) in xa
        .chunks(16)
        .zip(xb.chunks(16))
        .zip(ya.chunks(16))
        .zip(yb.chunks(16))
    {
        // Each step adds less than 2^124, so 16 steps fit in 128 bits.
        let mut sum = 0u128;
        for (((&xa, &xb), &ya), &yb) in xa.iter().zip(xb).zip(ya).zip(yb) {
            sum += u128::from(xa) * u128::from(ya + yb) + u128::from(xb) * u128::from(ya);
        }
        total = add(total, reduce(sum));
    }
    total
}

/// A random stream that both holders of a seed can expand.
#[derive(Clone)]
pub(crate) struct Stream {
    seed: [u8; 32],
    next: u32,
}

impl Stream {
    /// Draw zero begins at the first word of this public ChaCha20 key.
    pub(crate) fn public(seed: [u8; 32]) -> Self {
        Self { seed, next: 0 }
    }

    /// The stream of a secret seed in the run of the plan with this digest.
    pub(crate) fn new(seed: [u64; 4], plan: &[u64; 4]) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"sparq-mpc/three-party-stream/1\0");
        for word in plan.iter().chain(&seed) {
            hash.update(word.to_le_bytes());
        }
        Stream {
            seed: hash.finalize().into(),
            next: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(number: u64) -> Self {
        Stream::new([number; 4], &[0; 4])
    }

    /// A generator for chunk `chunk` of draw number `draw`. No two draws share output.
    pub(super) fn at(&self, draw: u32, chunk: usize) -> ChaCha20Rng {
        let chunk = u32::try_from(chunk).expect("a draw has fewer than 2^32 chunks");
        let mut rng = ChaCha20Rng::from_seed(self.seed);
        rng.set_stream(u64::from(draw) << 32 | u64::from(chunk));
        rng
    }

    pub(super) fn advance(&mut self) -> u32 {
        let draw = self.next;
        self.next = draw
            .checked_add(1)
            .expect("fewer than 2^32 draws from one seed");
        draw
    }

    /// Uniform words.
    pub(crate) fn bits(&mut self, len: usize) -> Vec<u64> {
        let draw = self.advance();
        let mut out = vec![0; len];
        out.par_chunks_mut(CHUNK)
            .enumerate()
            .for_each(|(i, chunk)| {
                let mut rng = self.at(draw, i);
                chunk.iter_mut().for_each(|w| *w = rng.next_u64());
            });
        out
    }

    /// Uniform field elements.
    pub(crate) fn field(&mut self, len: usize) -> Vec<u64> {
        let draw = self.advance();
        let mut out = vec![0; len];
        out.par_chunks_mut(CHUNK)
            .enumerate()
            .for_each(|(i, chunk)| {
                let mut rng = self.at(draw, i);
                for w in chunk {
                    *w = loop {
                        let candidate = rng.next_u64() & P;
                        if candidate != P {
                            break candidate;
                        }
                    };
                }
            });
        out
    }

    /// A uniform permutation of `0..len`.
    pub(crate) fn permutation(&mut self, len: usize) -> Vec<u32> {
        let draw = self.advance();
        let mut rng = self.at(draw, 0);
        let mut out: Vec<u32> = (0..u32::try_from(len).expect("below 2^32 rows")).collect();
        for i in (1..len).rev() {
            out.swap(i, below(&mut rng, i as u64 + 1) as usize);
        }
        out
    }
}

/// A uniform number below `bound`.
fn below(rng: &mut ChaCha20Rng, bound: u64) -> u64 {
    let zone = u64::MAX - u64::MAX % bound;
    loop {
        let draw = rng.next_u64();
        if draw < zone {
            return draw % bound;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fp;

    #[test]
    fn arithmetic_agrees_with_the_field_type() {
        let mut s = Stream::for_test(1);
        let mut xs = s.field(200);
        xs.extend([0, 1, P - 1, P - 2]);
        for (&x, &y) in xs.iter().zip(xs.iter().rev()) {
            assert_eq!(add(x, y), Fp::new(x).add(Fp::new(y)).value());
            assert_eq!(sub(x, y), Fp::new(x).sub(Fp::new(y)).value());
            assert_eq!(mul(x, y), Fp::new(x).mul(Fp::new(y)).value());
        }
        assert_eq!(reduce(u128::MAX), (u128::MAX % u128::from(P)) as u64);
        assert_eq!(reduce(u128::from(P)), 0);
        assert_eq!(reduce(u128::from(P) * u128::from(P)), 0);
    }

    #[test]
    fn a_long_inner_product_of_the_largest_values_does_not_overflow() {
        let top = vec![P - 1; 1000];
        // (−1)·(−1) three times, 1000 times.
        assert_eq!(cross_sum(&top, &top, &top, &top), 3000);
    }

    #[test]
    fn draws_differ_from_each_other_and_repeat_for_the_same_seed() {
        let mut a = Stream::for_test(3);
        let mut b = Stream::for_test(3);
        let first = a.bits(3 * CHUNK);
        assert_eq!(first, b.bits(3 * CHUNK));
        let second = a.bits(3 * CHUNK);
        let mut all = [first, second].concat();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 6 * CHUNK, "a word came twice");
    }

    #[test]
    fn a_permutation_has_every_place_once() {
        let mut s = Stream::for_test(4);
        for len in [0, 1, 2, 1000] {
            let mut p = s.permutation(len);
            p.sort_unstable();
            assert!(p.iter().copied().eq(0..len as u32));
        }
        // Every order of three is reached about equally often.
        let mut counts = std::collections::HashMap::new();
        for _ in 0..6000 {
            *counts.entry(s.permutation(3)).or_insert(0) += 1;
        }
        assert_eq!(counts.len(), 6);
        assert!(
            counts.values().all(|c| (800..1200).contains(c)),
            "{counts:?}"
        );
    }

    #[test]
    fn binary_field_laws() {
        let mut words = Stream::for_test(41).bits(3000);
        words.extend([MASK, MASK, 1, MASK, 2, MASK - 1]);
        for triple in words.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|i| triple[i] & MASK);
            let m = binary_mul;
            assert_eq!(m(a, m(b, c)), m(m(a, b), c));
            assert_eq!(m(a, b ^ c), m(a, b) ^ m(a, c));
            assert_eq!(m(a, b) == 0, a == 0 || b == 0);
            assert_eq!((0..63).fold(a, |x, _| m(x, x)), a);
            let (mut expected, mut x) = (0, a);
            for i in 0..63 {
                if b >> i & 1 != 0 {
                    expected ^= x;
                }
                x = (x << 1 & MASK) ^ ((x >> 62) * 3);
            }
            assert_eq!(m(a, b), expected);
        }
    }

    #[test]
    fn rabin_irreducibility() {
        fn gcd(mut a: u64, mut b: u64) -> u64 {
            while b != 0 {
                while a.leading_zeros() <= b.leading_zeros() {
                    a ^= b << (b.leading_zeros() - a.leading_zeros());
                }
                (a, b) = (b, a);
            }
            a
        }
        let mut x = 2;
        for i in 1..=63 {
            x = binary_mul(x, x);
            if i == 63 / 3 || i == 63 / 7 {
                assert_eq!(gcd((1 << 63) | 3, x ^ 2), 1);
            }
        }
        assert_eq!(x, 2);
    }
}
