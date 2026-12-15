//! Arithmetic shared by each lowering. All witness-dependent choices use wires.
use ark_bn254::Fr;
use ark_ec::AdditiveGroup;
use ark_ed_on_bn254::{EdwardsConfig, EdwardsProjective, Fr as Scalar};
use ark_ff::{BigInteger, PrimeField};
use ark_r1cs_std::{fields::fp::FpVar, groups::curves::twisted_edwards::AffineVar, prelude::*};
use ark_relations::gr1cs::{ConstraintSystemRef, Result};

pub type Cs = ConstraintSystemRef<Fr>;
pub type Wire = FpVar<Fr>;
pub type Bit = Boolean<Fr>;
pub type Point = AffineVar<EdwardsConfig, Wire>;

pub fn constant(n: u64) -> Wire {
    Wire::Constant(n.into())
}

fn external(x: &[Wire; 4]) -> [Wire; 4] {
    let ab = &x[0] + &x[1];
    let cd = &x[2] + &x[3];
    let b = &x[1] + &x[1] + &cd;
    let d = &x[3] + &x[3] + &ab;
    let y = &ab * Fr::from(4) + &b;
    let w = &cd * Fr::from(4) + &d;
    [&y + &d, y, &w + &b, w]
}

fn fifth(x: Wire) -> Wire {
    let square = &x * &x;
    &square * &square * x
}

pub fn sponge(words: &[Wire]) -> Wire {
    let (diag, rounds) = sparq_zk::poseidon2::parameters();
    let mut x = [
        constant(0),
        constant(0),
        constant(0),
        Wire::Constant(Fr::from((words.len() as u128) << 64)),
    ];
    for block in words.chunks(3) {
        for (v, w) in x.iter_mut().zip(block) {
            *v += w
        }
        x = external(&x);
        for (i, rc) in rounds.iter().enumerate() {
            if (4..60).contains(&i) {
                x[0] = fifth(&x[0] + rc[0]);
                let sum = &x[0] + &x[1] + &x[2] + &x[3];
                x = std::array::from_fn(|j| &x[j] * diag[j] + &sum);
            } else {
                x = external(&std::array::from_fn(|j| fifth(&x[j] + rc[j])));
            }
        }
    }
    x[0].clone()
}

pub fn scalar(cs: Cs, value: Scalar) -> Result<Vec<Bit>> {
    let values = value.into_bigint();
    let bits = (0..Scalar::MODULUS_BIT_SIZE)
        .map(|i| Bit::new_witness(cs.clone(), || Ok(values.get_bit(i as usize))))
        .collect::<Result<Vec<_>>>()?;
    let mut max = Scalar::MODULUS;
    max.0[0] -= 1;
    Bit::enforce_smaller_or_equal_than_le(&bits, max)?;
    Ok(bits)
}

pub fn fixed(base: EdwardsProjective, bits: &[Bit]) -> Result<Point> {
    let multiples = std::iter::successors(Some(base), |p| Some(p.double()))
        .take(bits.len())
        .collect::<Vec<_>>();
    let mut acc = Point::zero();
    acc.precomputed_base_scalar_mul_le(bits.iter().zip(&multiples))?;
    Ok(acc)
}

// Derive the packed word from bounded calendar components. Missing slots
// use a valid dummy date internally and contribute exactly zero.
pub fn date(cs: Cs, value: u32, live: &Bit, cutoff: &Wire) -> Result<(Wire, Bit)> {
    let present = Bit::new_witness(cs.clone(), || Ok(value != 0))?;
    present.conditional_enforce_equal(&Bit::FALSE, &!live)?;
    let v = if value == 0 { 10101 } else { value };
    let part = |n: u32, size| -> Result<(Wire, Vec<Bit>)> {
        let w = Wire::new_witness(cs.clone(), || Ok(Fr::from(n)))?;
        let (bits, _) = w.to_bits_le_with_top_bits_zero(size)?;
        Ok((w, bits))
    };
    let (century, c) = part(v / 1000000, 7)?;
    let (yy, y) = part(v / 10000 % 100, 7)?;
    Bit::enforce_smaller_or_equal_than_le(&c, [99])?;
    Bit::enforce_smaller_or_equal_than_le(&y, [99])?;
    let year = &century * Fr::from(100) + &yy;
    year.enforce_not_equal(&constant(0))?;
    let leap = !(&y[0] | &y[1]) & (yy.is_neq(&constant(0))? | !(&c[0] | &c[1]));
    let (month, _) = part(v / 100 % 100, 4)?;
    let (day, _) = part(v % 100, 5)?;
    day.enforce_not_equal(&constant(0))?;
    // Exactly one month. Use its length to range-check the day.
    let mut flags = constant(0);
    let mut limit = constant(0);
    for (i, n) in [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
        .into_iter()
        .enumerate()
    {
        let flag = Wire::from(month.is_eq(&constant(i as u64 + 1))?);
        flags += &flag;
        limit += &flag * Fr::from(n);
        if i == 1 {
            limit += flag * Wire::from(leap.clone())
        }
    }
    flags.enforce_equal(&constant(1))?;
    let _ = (limit - &day).to_bits_le_with_top_bits_zero(5)?;
    let code = year * Fr::from(10000) + month * Fr::from(100) + day;
    let code = present.select(&code, &constant(0))?;
    let delta = cutoff + Fr::from(1u64 << 27) - &code;
    let (bits, _) = delta.to_bits_le_with_top_bits_zero(28)?;
    Ok((code, present & &bits[27]))
}
