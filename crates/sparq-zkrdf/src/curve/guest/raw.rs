//! The raw operations of the base field on 384-bit integers, as twelve
//! little-endian words.
//!
//! Inputs are below the modulus or results of these operations. A result is
//! congruent to the exact one and below 2^384, but the zkVM does not prove that
//! it is below the modulus: a dishonest prover may add multiples of it. The
//! software version for tests does the same.

pub(super) type Limbs = [u32; 12];

pub(super) const MODULUS: Limbs = [
    0xffff_aaab,
    0xb9fe_ffff,
    0xb153_ffff,
    0x1eab_fffe,
    0xf6b0_f624,
    0x6730_d2a0,
    0xf385_12bf,
    0x6477_4b84,
    0x434b_acd7,
    0x4b1b_a7b6,
    0x397f_e69a,
    0x1a01_11ea,
];

/// Whether a < b.
pub(super) fn less(a: &Limbs, b: &Limbs) -> bool {
    for i in (0..12).rev() {
        if a[i] != b[i] {
            return a[i] < b[i];
        }
    }
    false
}

/// The representative below the modulus, by subtraction alone.
pub(super) fn reduce(a: &Limbs) -> Limbs {
    let mut value = *a;
    while !less(&value, &MODULUS) {
        let mut borrow = 0;
        for (word, m) in value.iter_mut().zip(MODULUS) {
            let (d, b1) = word.overflowing_sub(m);
            let (d, b2) = d.overflowing_sub(borrow);
            *word = d;
            borrow = u32::from(b1 | b2);
        }
    }
    value
}

#[cfg(target_os = "zkvm")]
pub(super) use zkvm::*;

#[cfg(target_os = "zkvm")]
mod zkvm {
    use super::{Limbs, MODULUS};
    use risc0_bigint2::field::unchecked as bigint;

    // The square of the modulus, which the multiplication in Fp2 takes.
    const SQUARE: [u32; 24] = {
        let mut out = [0u32; 24];
        let mut i = 0;
        while i < 12 {
            let mut carry = 0u64;
            let mut j = 0;
            while j < 12 {
                let sum = out[i + j] as u64 + MODULUS[i] as u64 * MODULUS[j] as u64 + carry;
                out[i + j] = sum as u32;
                carry = sum >> 32;
                j += 1;
            }
            out[i + 12] = carry as u32;
            i += 1;
        }
        out
    };

    pub(in super::super) fn add(a: &Limbs, b: &Limbs, out: &mut Limbs) {
        bigint::modadd_384(a, b, &MODULUS, out);
    }

    pub(in super::super) fn sub(a: &Limbs, b: &Limbs, out: &mut Limbs) {
        bigint::modsub_384(a, b, &MODULUS, out);
    }

    pub(in super::super) fn mul(a: &Limbs, b: &Limbs, out: &mut Limbs) {
        bigint::modmul_384(a, b, &MODULUS, out);
    }

    /// The zkVM proves a * out = 1, so there is no proof for a zero input.
    pub(in super::super) fn invert(a: &Limbs, out: &mut Limbs) {
        bigint::modinv_384(a, &MODULUS, out);
    }

    pub(in super::super) fn add2(a: &[Limbs; 2], b: &[Limbs; 2], out: &mut [Limbs; 2]) {
        bigint::extfield_deg2_add_384(a, b, &MODULUS, out);
    }

    pub(in super::super) fn sub2(a: &[Limbs; 2], b: &[Limbs; 2], out: &mut [Limbs; 2]) {
        bigint::extfield_deg2_sub_384(a, b, &MODULUS, out);
    }

    /// The product modulo x^2 + 1.
    pub(in super::super) fn mul2(a: &[Limbs; 2], b: &[Limbs; 2], out: &mut [Limbs; 2]) {
        bigint::extfield_xxone_mul_384(a, b, &MODULUS, &SQUARE, out);
    }
}

#[cfg(not(target_os = "zkvm"))]
pub(super) use software::*;

// Exact arithmetic through another implementation, with results that exceed
// the modulus where they fit, like those of a dishonest prover.
#[cfg(not(target_os = "zkvm"))]
mod software {
    use super::{reduce, Limbs, MODULUS};
    use bls12_381_plus::fp::Fp;

    fn field(a: &Limbs) -> Fp {
        let mut bytes = [0; 48];
        for (chunk, word) in bytes.rchunks_exact_mut(4).zip(reduce(a)) {
            chunk.copy_from_slice(&word.to_be_bytes());
        }
        Fp::from_bytes(&bytes).expect("a reduced value")
    }

    fn store(value: Fp, out: &mut Limbs) {
        let bytes = value.to_bytes();
        for (word, chunk) in out.iter_mut().zip(bytes.rchunks_exact(4)) {
            *word = u32::from_be_bytes(chunk.try_into().expect("four bytes"));
        }
        // Eight more multiples always fit below 2^384.
        for _ in 0..out[0] % 9 {
            let mut carry = 0;
            for (word, m) in out.iter_mut().zip(MODULUS) {
                let sum = u64::from(*word) + u64::from(m) + carry;
                *word = sum as u32;
                carry = sum >> 32;
            }
            assert_eq!(carry, 0);
        }
    }

    pub(in super::super) fn add(a: &Limbs, b: &Limbs, out: &mut Limbs) {
        store(field(a) + field(b), out);
    }

    pub(in super::super) fn sub(a: &Limbs, b: &Limbs, out: &mut Limbs) {
        store(field(a) - field(b), out);
    }

    pub(in super::super) fn mul(a: &Limbs, b: &Limbs, out: &mut Limbs) {
        store(field(a) * field(b), out);
    }

    pub(in super::super) fn invert(a: &Limbs, out: &mut Limbs) {
        let inverse = field(a).invert();
        store(inverse.expect("no proof for a zero input"), out);
    }

    pub(in super::super) fn add2(a: &[Limbs; 2], b: &[Limbs; 2], out: &mut [Limbs; 2]) {
        add(&a[0], &b[0], &mut out[0]);
        add(&a[1], &b[1], &mut out[1]);
    }

    pub(in super::super) fn sub2(a: &[Limbs; 2], b: &[Limbs; 2], out: &mut [Limbs; 2]) {
        sub(&a[0], &b[0], &mut out[0]);
        sub(&a[1], &b[1], &mut out[1]);
    }

    pub(in super::super) fn mul2(a: &[Limbs; 2], b: &[Limbs; 2], out: &mut [Limbs; 2]) {
        let [a0, a1] = a.each_ref().map(field);
        let [b0, b1] = b.each_ref().map(field);
        store(a0 * b0 - a1 * b1, &mut out[0]);
        store(a0 * b1 + a1 * b0, &mut out[1]);
    }
}
