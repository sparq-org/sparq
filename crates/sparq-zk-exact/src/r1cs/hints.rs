//! Assignment-only shortcuts for ark-r1cs-std's wire order. This marker
//! belongs to one fresh constraint system. It cannot affect another proof,
//! setup, matrix construction, or the independent gadget oracle.
use super::*;
use ark_ff::Field;
use ark_relations::gr1cs::SynthesisError;
use std::any::TypeId;

struct Hints;

// Record actual invocations independently of the enable marker. Keeping
// these on the CS also works when multiple tests synthesize in parallel.
#[cfg(test)]
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Hits {
    pub sponge: usize,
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
