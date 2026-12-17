//! Assignment-only shortcuts for ark-r1cs-std's wire order. This marker
//! belongs to one fresh constraint system. It cannot affect another proof,
//! setup, matrix construction, or the independent gadget oracle.
use super::*;
use ark_ec::{twisted_edwards::TECurveConfig, CurveGroup};
use ark_ed_on_bn254::EdwardsAffine;
use ark_ff::{Field, Zero};
use ark_relations::gr1cs::SynthesisError;
use std::any::TypeId;

struct Hints;

// Record actual invocations independently of the enable marker. Keeping
// these on the CS also works when multiple tests synthesize in parallel.
#[cfg(test)]
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Hits {
    pub sponge: usize,
    pub variable: usize,
    pub fixed: usize,
}

#[cfg(test)]
fn record(cs: &Cs, f: impl FnOnce(&mut Hits)) {
    let system = cs.borrow().unwrap();
    let mut cache = system.cache_map.borrow_mut();
    let counts = cache
        .entry(TypeId::of::<Hits>())
        .or_insert_with(|| Box::<Hits>::default());
    f(counts.downcast_mut::<Hits>().unwrap());
}

#[cfg(test)]
pub(crate) fn hits(cs: &Cs) -> Hits {
    let mut hits = Hits::default();
    record(cs, |current| hits = *current);
    hits
}

pub(crate) fn enable(cs: &Cs) -> Result<()> {
    if cs.is_in_setup_mode() || cs.should_construct_matrices() {
        return Err(SynthesisError::Unsatisfiable);
    }
    cs.borrow()
        .ok_or(SynthesisError::MissingCS)?
        .cache_map
        .borrow_mut()
        .insert(TypeId::of::<Hints>(), Box::new(Hints));
    Ok(())
}

pub(super) fn enabled(cs: &Cs) -> bool {
    !cs.is_none()
        && !cs.is_in_setup_mode()
        && !cs.should_construct_matrices()
        && cs
            .borrow()
            .is_some_and(|s| s.cache_map.borrow().contains_key(&TypeId::of::<Hints>()))
}

fn external([a, b, c, d]: [Fr; 4]) -> [Fr; 4] {
    let ab = a + b;
    let cd = c + d;
    let bb = b.double() + cd;
    let dd = d.double() + ab;
    let y = ab.double().double() + bb;
    let w = cd.double().double() + dd;
    [y + dd, y, w + bb, w]
}

// Every nonconstant S-box allocates x², x⁴ and x⁵ in that order. Constant
// prefixes allocate nothing. Retain the last four outputs as variables for
// the final linear combination, just like the ordinary gadget.
pub(super) fn sponge(cs: &Cs, words: &[Wire]) -> Result<Wire> {
    #[cfg(test)]
    record(cs, |hits| hits.sponge += 1);
    let (diag, rounds) = sparq_zk::poseidon2::parameters();
    let mut x = [
        Fr::ZERO,
        Fr::ZERO,
        Fr::ZERO,
        Fr::from((words.len() as u128) << 64),
    ];
    let mut active = false;
    for (bi, block) in words.chunks(3).enumerate() {
        for (v, w) in x.iter_mut().zip(block) {
            *v += w.value()?;
            active |= !w.is_constant();
        }
        x = external(x);
        for (i, rc) in rounds.iter().enumerate() {
            let last = bi + 1 == words.len().div_ceil(3) && i + 1 == rounds.len();
            let fifth = |v: Fr| -> Result<Fr> {
                let a = v.square();
                let b = a.square();
                let c = b * v;
                if active {
                    let _ = cs.new_witness_variable(|| Ok(a))?;
                    let _ = cs.new_witness_variable(|| Ok(b))?;
                    if !last {
                        let _ = cs.new_witness_variable(|| Ok(c))?;
                    }
                }
                Ok(c)
            };
            if (4..60).contains(&i) {
                x[0] = fifth(x[0] + rc[0])?;
                let sum = x[0] + x[1] + x[2] + x[3];
                x = std::array::from_fn(|j| x[j] * diag[j] + sum);
            } else if last {
                let mut y = std::array::from_fn(|_| constant(0));
                for j in 0..4 {
                    let value = fifth(x[j] + rc[j])?;
                    y[j] = Wire::new_witness(cs.clone(), || Ok(value))?;
                }
                return Ok(super::external(&y)[0].clone());
            } else {
                for j in 0..4 {
                    x[j] = fifth(x[j] + rc[j])?;
                }
                x = external(x);
            }
        }
    }
    Err(SynthesisError::AssignmentMissing)
}

fn point(cs: &Cs, h: EdwardsAffine) -> Result<Point> {
    Ok(Point::new(
        Wire::new_witness(cs.clone(), || Ok(h.x))?,
        Wire::new_witness(cs.clone(), || Ok(h.y))?,
    ))
}

// Constant operands have a different allocation pattern. Let arkworks
// handle those cases, including the first addition to the identity.
fn plus(p: &Point, q: &Point, hint: EdwardsAffine) -> Result<Point> {
    if p.is_constant() || q.is_constant() {
        return Ok(p + q);
    }
    let cs = p.cs();
    let (x, y) = (p.x.value()?, p.y.value()?);
    let (a, b) = (q.x.value()?, q.y.value()?);
    let v = x * b;
    let w = y * a;
    for t in [(y - EdwardsConfig::COEFF_A * x) * (a + b), v, w, v * w] {
        let _ = cs.new_witness_variable(|| Ok(t))?;
    }
    point(&cs, hint)
}

fn twice(p: &Point, hint: EdwardsAffine) -> Result<Point> {
    let cs = p.cs();
    let (x, y) = (p.x.value()?, p.y.value()?);
    for t in [x * y, x.square(), y.square()] {
        let _ = cs.new_witness_variable(|| Ok(t))?;
    }
    point(&cs, hint)
}

// Little-endian double-and-add. Select the projective accumulator with
// field arithmetic and keep the original Boolean selection gadget below.
pub(crate) fn variable(key: &Point, bits: &[Bit]) -> Result<Point> {
    if !enabled(&key.cs()) || bits.iter().any(|b| b.is_constant()) {
        return key.scalar_mul_le(bits.iter());
    }
    #[cfg(test)]
    record(&key.cs(), |hits| hits.variable += 1);
    let mut acc = EdwardsProjective::zero();
    // AffineVar::value calls an asserting constructor. Preserve its checks
    // while reporting malformed coordinates as synthesis failures.
    let point = EdwardsAffine::new_unchecked(key.x.value()?, key.y.value()?);
    if !point.is_on_curve() || !point.is_in_correct_subgroup_assuming_on_curve() {
        return Err(SynthesisError::Unsatisfiable);
    }
    let mut power = EdwardsProjective::from(point);
    let mut steps = Vec::with_capacity(2 * bits.len());
    for bit in bits {
        let tmp = acc + power;
        let choice = Fr::from(bit.value()?);
        let select = |a: Fr, b: Fr| a + (b - a) * choice;
        acc = EdwardsProjective::new_unchecked(
            select(acc.x, tmp.x),
            select(acc.y, tmp.y),
            select(acc.t, tmp.t),
            select(acc.z, tmp.z),
        );
        power.double_in_place();
        steps.extend([tmp, power]);
    }
    let hints = EdwardsProjective::normalize_batch(&steps);
    let mut sum = Point::zero();
    let mut multiple = key.clone();
    for (b, h) in bits.iter().zip(hints.chunks_exact(2)) {
        let tmp = plus(&sum, &multiple, h[0])?;
        sum = b.select(&tmp, &sum)?;
        multiple = twice(&multiple, h[1])?;
    }
    Ok(sum)
}

// Use arkworks' two-bit lookups for each public pair of powers. Batch the
// public table normalization and then the private prefix sums separately.
pub(super) fn fixed(base: EdwardsProjective, bits: &[Bit]) -> Result<Point> {
    #[cfg(test)]
    record(&bits.cs(), |hits| hits.fixed += 1);
    let mut p = base;
    let mut powers = Vec::with_capacity(3 * (bits.len() / 2));
    for _ in bits.chunks_exact(2) {
        let b = p.double();
        powers.extend([p, b, p + b]);
        p = b.double();
    }
    let table = EdwardsProjective::normalize_batch(&powers);
    let mut acc = EdwardsProjective::zero();
    let mut steps = Vec::with_capacity(bits.len() / 2);
    for (pair, h) in bits.chunks_exact(2).zip(table.chunks_exact(3)) {
        let low = Fr::from(pair[0].value()?);
        let high = Fr::from(pair[1].value()?);
        let lookup = |a: Fr, b: Fr, c: Fr, d: Fr| {
            let lo = a + (b - a) * low;
            let hi = c + (d - c) * low;
            lo + (hi - lo) * high
        };
        acc += EdwardsAffine::new_unchecked(
            lookup(Fr::ZERO, h[0].x, h[1].x, h[2].x),
            lookup(Fr::ONE, h[0].y, h[1].y, h[2].y),
        );
        steps.push(acc);
    }
    let hints = EdwardsProjective::normalize_batch(&steps);
    let mut sum = Point::zero();
    for ((pair, h), prefix) in bits.chunks_exact(2).zip(table.chunks_exact(3)).zip(hints) {
        let x = Wire::two_bit_lookup(pair, &[Fr::ZERO, h[0].x, h[1].x, h[2].x])?;
        let y = Wire::two_bit_lookup(pair, &[Fr::ONE, h[0].y, h[1].y, h[2].y])?;
        sum = plus(&sum, &Point::new(x, y), prefix)?;
    }
    if let [bit] = bits.chunks_exact(2).remainder() {
        let tmp = &sum + p;
        sum = bit.select(&tmp, &sum)?;
    }
    Ok(sum)
}
