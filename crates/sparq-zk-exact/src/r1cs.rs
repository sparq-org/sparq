//! Arithmetic shared by each lowering. All witness-dependent choices use wires.
use ark_bn254::Fr;
use ark_ec::AdditiveGroup;
use ark_ed_on_bn254::{EdwardsConfig, EdwardsProjective, Fr as Scalar};
use ark_ff::{BigInteger, PrimeField};
use ark_r1cs_std::{fields::fp::FpVar, groups::curves::twisted_edwards::AffineVar, prelude::*};
use ark_relations::gr1cs::{ConstraintSystemRef, Result};

mod curve;
pub(crate) mod hints;

#[cfg(test)]
pub(crate) use curve::tests::{each_witness_is_bound, free_witnesses};
pub use curve::{fixed, representative, variable};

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

pub type State = [Wire; 4];

/// An empty sponge with this capacity word, the length times 2^64.
pub fn start(capacity: Wire) -> State {
    [constant(0), constant(0), constant(0), capacity]
}

/// Add up to three words to the rate and apply the permutation.
pub fn absorb(x: &mut State, block: &[Wire]) {
    let (diag, rounds) = sparq_zk::poseidon2::parameters();
    for (v, w) in x.iter_mut().zip(block) {
        *v += w
    }
    *x = external(x);
    for (i, rc) in rounds.iter().enumerate() {
        if (4..60).contains(&i) {
            x[0] = fifth(&x[0] + rc[0]);
            let sum = &x[0] + &x[1] + &x[2] + &x[3];
            *x = std::array::from_fn(|j| &x[j] * diag[j] + &sum);
        } else {
            *x = external(&std::array::from_fn(|j| fifth(&x[j] + rc[j])));
        }
    }
}

pub fn sponge(words: &[Wire]) -> Result<Wire> {
    let cs = words.cs();
    if hints::enabled(&cs) {
        return hints::sponge(&cs, words);
    }
    let mut x = start(Wire::Constant(Fr::from((words.len() as u128) << 64)));
    for block in words.chunks(3) {
        absorb(&mut x, block);
    }
    Ok(x[0].clone())
}

/// The registry node [`sparq_merkle_suite::columns::registry::node`].
pub fn compress(children: [Wire; 4]) -> Result<Wire> {
    let cs = children.cs();
    let first = children[0].clone();
    if hints::enabled(&cs) {
        return Ok(hints::compress(&cs, &children)? + first);
    }
    let mut x = children;
    absorb(&mut x, &[]);
    Ok(&x[0] + first)
}

/// The list digest [`sparq_merkle_suite::columns::registry::chain`].
pub fn chain(words: &[Wire]) -> Result<Wire> {
    let word = |list: &[Wire], i: usize| list.get(i).cloned().unwrap_or_else(|| constant(0));
    let (head, rest) = words.split_at(words.len().min(4));
    let mut state = compress(std::array::from_fn(|i| word(head, i)))?;
    for block in rest.chunks(3) {
        state = compress([state, word(block, 0), word(block, 1), word(block, 2)])?;
    }
    Ok(state)
}

/// A code derived from bounded calendar components. No assignment gives a
/// value outside the positive four-digit Gregorian calendar.
pub fn calendar(cs: &Cs, v: u32) -> Result<Wire> {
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
    Ok(year * Fr::from(10000) + month * Fr::from(100) + day)
}

/// Compare a date code with a cutoff below 2^27. This also confines the code
/// to `cutoff - 2^27 < code <= cutoff + 2^27`, which holds for every code that
/// an issuer signs.
pub fn at_most(code: &Wire, cutoff: &Wire) -> Result<Bit> {
    let delta = cutoff + Fr::from(1u64 << 27) - code;
    let (bits, _) = delta.to_bits_le_with_top_bits_zero(28)?;
    Ok(bits[27].clone())
}
