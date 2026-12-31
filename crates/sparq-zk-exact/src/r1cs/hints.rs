//! Assignment-only shortcuts for ark-r1cs-std's wire order. This marker
//! belongs to one fresh constraint system. It cannot affect another proof,
//! setup, matrix construction, or the independent gadget oracle.
use super::*;
use ark_ed_on_bn254::EdwardsAffine;
use ark_ff::Field;
use ark_relations::gr1cs::SynthesisError;
use std::any::TypeId;
use zeroize::Zeroizing;

struct Hints;

// Record actual invocations independently of the enable marker. Keeping
// these on the CS also works when multiple tests synthesize in parallel.
#[cfg(test)]
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Hits {
    pub sponge: usize,
    #[cfg(feature = "fast-age-scan")]
    pub age_rows: usize,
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
// prefixes allocate nothing. The last permutation retains its last four
// outputs as variables for the final linear combination, just like the
// ordinary gadget, and returns the first lane.
fn permute(cs: &Cs, mut x: [Fr; 4], active: bool, last: bool) -> Result<([Fr; 4], Option<Wire>)> {
    let (diag, rounds) = sparq_zk::poseidon2::parameters();
    x = external(x);
    for (i, rc) in rounds.iter().enumerate() {
        let last = last && i + 1 == rounds.len();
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
            return Ok((x, Some(super::external(&y)[0].clone())));
        } else {
            for j in 0..4 {
                x[j] = fifth(x[j] + rc[j])?;
            }
            x = external(x);
        }
    }
    Ok((x, None))
}

/// Assignment only. Setup and matrix synthesis always use the original scan.
/// Keep every Boolean witness in low-to-high order. The weighted sum in the
/// gadget is a linear expression with no witness of its own, so its value is
/// exactly the low 28 bits of the same canonical representative. Retain the
/// shifted wire in the result so the packed column still drives the sponge.
#[cfg(feature = "fast-age-scan")]
pub(crate) fn age_row(cs: &Cs, shifted: &Wire, code: u32) -> Result<Option<(Wire, Bit)>> {
    if !enabled(cs) {
        return Ok(None);
    }
    #[cfg(test)]
    record(cs, |hits| hits.age_rows += 1);
    let difference = (shifted.value()? - Fr::from(code)).into_bigint();
    let mut low = 0u32;
    let mut last = Bit::FALSE;
    for k in 0..28 {
        let bit = difference.get_bit(k);
        last = Bit::new_witness(cs.clone(), || Ok(bit))?;
        low |= u32::from(bit) << k;
    }
    Ok(Some((shifted - Fr::from(low), last)))
}

pub(super) fn sponge(cs: &Cs, words: &[Wire]) -> Result<Wire> {
    #[cfg(test)]
    record(cs, |hits| hits.sponge += 1);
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
        let (next, out) = permute(cs, x, active, bi + 1 == words.len().div_ceil(3))?;
        if let Some(out) = out {
            return Ok(out);
        }
        x = next;
    }
    Err(SynthesisError::AssignmentMissing)
}

/// First lane of one permutation over four nonconstant words.
pub(super) fn compress(cs: &Cs, words: &[Wire; 4]) -> Result<Wire> {
    #[cfg(test)]
    record(cs, |hits| hits.sponge += 1);
    let mut x = [Fr::ZERO; 4];
    for (v, w) in x.iter_mut().zip(words) {
        *v = w.value()?;
    }
    permute(cs, x, true, true)?
        .1
        .ok_or(SynthesisError::AssignmentMissing)
}

/// Inverses in the order that a run of incomplete additions divides. They
/// only save inversions: the reader checks each one before using it.
///
/// They derive from signature and commitment secrets, so clear them on drop.
#[derive(Default)]
pub(super) struct Inverses {
    values: Zeroizing<Vec<Fr>>,
    next: usize,
}
impl Iterator for Inverses {
    type Item = Fr;
    fn next(&mut self) -> Option<Fr> {
        let v = self.values.get(self.next).copied();
        self.next += 1;
        v
    }
}

type Quotients = Zeroizing<Vec<(Fr, Fr)>>;

// Each entry is a quotient n / d. Invert the product of all nonzero d once.
fn invert(quotients: &Quotients) -> Inverses {
    let mut values = Zeroizing::new(Vec::with_capacity(quotients.len()));
    let mut product = Fr::ONE;
    for &(_, d) in quotients.iter() {
        values.push(product);
        if d != Fr::ZERO {
            product *= d;
        }
    }
    let mut inverse = product.inverse().unwrap_or_default();
    for (v, &(n, d)) in values.iter_mut().zip(quotients.iter()).rev() {
        if d == Fr::ZERO {
            *v = Fr::ZERO;
        } else {
            *v *= inverse * n;
            inverse *= d;
        }
    }
    Inverses { values, next: 0 }
}

// The Montgomery u-coordinate (Z + Y) / (Z - Y) as a fraction.
fn fraction(p: &EdwardsProjective) -> (Fr, Fr) {
    (p.z + p.y, p.z - p.y)
}

/// 1 / (u_q - u_p) for each chord of one segment of [`fixed`].
pub(super) fn chain(
    bits: &[Bit],
    windows: &[[(Fr, Fr); 4]],
    points: &[EdwardsAffine],
) -> Result<Inverses> {
    let mut acc: Option<EdwardsProjective> = None;
    let mut quotients = Quotients::new(Vec::with_capacity(windows.len()));
    for ((b, xy), points) in bits.chunks(2).zip(windows).zip(points.chunks(4)) {
        let high = b.get(1).map_or(Ok(false), |b| b.value())?;
        let i = usize::from(b[0].value()?) + 2 * usize::from(high);
        acc = Some(match acc {
            Some(p) => {
                let (n, d) = fraction(&p);
                quotients.push((d, xy[i].0 * d - n));
                p + points[i]
            }
            None => points[i].into(),
        });
    }
    Ok(invert(&quotients))
}

/// The three divisors of each window of [`variable`]: 2 B v of [c]Q, then
/// those of the two chords. `u` holds the coordinates of Q and 3Q.
pub(super) fn ladder(q: EdwardsProjective, u: [Fr; 2], bits: &[Bit]) -> Result<Inverses> {
    let b = <EdwardsConfig as ark_ec::twisted_edwards::MontCurveConfig>::COEFF_B.double();
    let multiples = [q, q.double() + q];
    let mut acc = q;
    let mut quotients = Quotients::new(Vec::with_capacity(3 * bits.len() / 2));
    for w in bits.chunks_exact(2).rev() {
        let (lo, hi) = (w[0].value()?, w[1].value()?);
        // v = (Z + Y) Z / ((Z - Y) X).
        let (n, d) = fraction(&acc);
        quotients.push((d * acc.x, b * n * acc.z));
        let two = acc.double();
        let (n, d) = fraction(&two);
        let k = usize::from(lo == hi);
        quotients.push((d, u[k] * d - n));
        let step = if hi { multiples[k] } else { -multiples[k] };
        let sum = two + step;
        let (m, e) = fraction(&sum);
        quotients.push((d * e, n * e - m * d));
        acc = sum + two;
    }
    Ok(invert(&quotients))
}
