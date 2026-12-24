//! Expand the local setup circuit directly into sparse R1CS matrices.
//!
//! Arkworks' ordinary finalization first interns a full expanded LC map.
//! Here the original system stays immutable and only live expressions are
//! expanded. Keep the raw row oracle in sync with ark-relations on upgrades.

use super::{ConstraintSystem, ConstraintSystemRef, Fr, Matrix};
use ark_ff::{One, Zero};
use ark_relations::gr1cs::{LinearCombination as Lc, Variable, R1CS_PREDICATE_LABEL};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

#[cfg(test)]
thread_local! {
    pub(super) static EXTRACTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Bound retained scratch independently of the widths in the circuit.
const MAX_COEFFICIENTS: usize = 4096;
const MAX_BUFFERS: usize = 32;
const MAX_CAPACITY: usize = 1024;

// Each row occurrence consumes one use. LC references always point to
// earlier indices, so a reverse pass finds exactly the reachable edges.
// Arkworks compactifies *all* combinations if any combination is nested,
// including one that is unreachable from the rows.
fn uses(cs: &ConstraintSystem<Fr>, rows: &[Vec<Variable>]) -> (Vec<usize>, Vec<bool>, bool) {
    let mut remaining = vec![0; cs.lc_map.num_lcs()];
    for var in rows.iter().flatten() {
        if let Some(i) = var.get_lc_index() {
            remaining[i] += 1;
        }
    }
    let roots = remaining.iter().map(|&count| count != 0).collect();
    let mut nested = false;
    for i in (0..remaining.len()).rev() {
        for (_, var) in cs.lc_map.get(i).unwrap() {
            if let Some(j) = var.get_lc_index() {
                assert!(j < i);
                nested = true;
                if remaining[i] != 0 {
                    remaining[j] += 1;
                }
            }
        }
    }
    (remaining, roots, nested)
}

fn expand(
    cs: &ConstraintSystem<Fr>,
    remaining: &mut [usize],
    roots: &[bool],
    nested: bool,
) -> Vec<Lc<Fr>> {
    let mut ready = vec![Lc::zero(); remaining.len()];
    let mut coefficients = BTreeMap::new();
    let mut free = Vec::new();
    let mut buf = Lc::zero();
    for i in 0..remaining.len() {
        if remaining[i] == 0 {
            continue;
        }
        let terms = cs.lc_map.get(i).unwrap();
        if !nested || (roots[i] && terms.clone().all(|(_, v)| !v.is_lc())) {
            let mut row = cs.get_lc(Variable::symbolic_lc(i));
            if nested {
                // make_row may reuse this allocation on the final use.
                // Discard the space for duplicates before caching the row.
                row.compactify();
                row.0.shrink_to_fit();
            }
            ready[i] = row;
            continue;
        }

        buf.clear();
        let mut source = None;
        for (p, (&id, &var)) in terms.enumerate() {
            // An interned ID is meaningful only in this immutable system.
            // Resolve misses through arkworks in the original term order.
            let k = if let Some(&k) = coefficients.get(&id) {
                k
            } else {
                let lc = source.get_or_insert_with(|| cs.get_lc(Variable::symbolic_lc(i)));
                let (k, v) = lc[p];
                assert_eq!(v, var);
                if coefficients.len() < MAX_COEFFICIENTS {
                    coefficients.insert(id, k);
                }
                k
            };
            let Some(j) = var.get_lc_index() else {
                buf.push((k, var));
                continue;
            };
            if k.is_one() {
                buf.0.extend_from_slice(&ready[j].0);
            } else {
                buf.extend(
                    ready[j]
                        .iter()
                        .filter(|(c, v)| !c.is_zero() && !v.is_zero())
                        .map(|(c, v)| (k * c, *v)),
                );
            }
            remaining[j] -= 1;
            if remaining[j] == 0 {
                let mut slot = std::mem::take(&mut ready[j]);
                if free.len() < MAX_BUFFERS && slot.0.capacity() <= MAX_CAPACITY {
                    slot.clear();
                    free.push(slot);
                }
            }
        }
        buf.compactify();
        // A root can outlive the conversion in a cached template. Keep
        // spare capacity from recycled intermediates out of those rows.
        ready[i] = if roots[i] {
            buf.clone()
        } else {
            let mut slot = free.pop().unwrap_or_default();
            slot.0.extend_from_slice(&buf.0);
            slot
        };
    }
    ready
}

pub(super) fn matrices(system: &ConstraintSystemRef<Fr>) -> Vec<Matrix<Fr>> {
    #[cfg(test)]
    EXTRACTIONS.set(EXTRACTIONS.get() + 1);
    let cs = system.borrow().expect("local setup");
    assert_eq!(cs.num_predicates(), 1);
    let rows = cs.predicate_constraint_systems[R1CS_PREDICATE_LABEL].get_constraints();
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|m| m.len() == cs.num_constraints()));

    let (mut remaining, roots, nested) = uses(&cs, rows);
    let mut ready = expand(&cs, &mut remaining, &roots, nested);
    let mut row = |&var: &Variable| {
        let lc = if let Some(i) = var.get_lc_index() {
            remaining[i] -= 1;
            if remaining[i] == 0 {
                std::mem::take(&mut ready[i])
            } else {
                ready[i].clone()
            }
        } else {
            cs.get_lc(var)
        };
        system.make_row(lc).expect("local setup")
    };
    let matrices = rows
        .iter()
        .map(|m| m.iter().map(&mut row).collect())
        .collect();
    assert!(remaining.iter().all(|&count| count == 0));
    matrices
}
