//! Expand the local setup circuit directly into sparse R1CS matrices.
//!
//! Arkworks' ordinary finalization first interns a full expanded LC map.
//! Here the original system stays immutable and only live expressions are
//! expanded. Keep the raw row oracle in sync with ark-relations on upgrades.

use super::{ConstraintSystem, ConstraintSystemRef, Fr, Matrix};
use ark_ff::{One, Zero};
use ark_relations::gr1cs::{LinearCombination as Lc, Variable, R1CS_PREDICATE_LABEL};
use std::{cmp::Ordering, collections::BTreeMap};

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

type Term = (Fr, Variable);

// Terms as consecutive runs, each strictly increasing in its variable. The
// rows that make up an expression are sorted already and mostly name the
// same variables, so merging them beats sorting their terms again.
#[derive(Default)]
struct Runs {
    terms: Vec<Term>,
    // Start of every run after the first.
    starts: Vec<usize>,
    scratch: Vec<Term>,
}

impl Runs {
    fn clear(&mut self) {
        self.terms.clear();
        self.starts.clear();
    }

    // Append terms that are strictly increasing among themselves.
    fn append(&mut self, run: impl IntoIterator<Item = Term>) {
        let start = self.terms.len();
        self.terms.extend(run);
        if start > 0 && start < self.terms.len() && self.terms[start - 1].1 >= self.terms[start].1 {
            self.starts.push(start);
        }
    }

    // The result of `Lc::compactify` on the terms: sorted, with the
    // coefficients of equal variables added, zero sums included.
    fn compactify(&mut self) -> &[Term] {
        while !self.starts.is_empty() {
            self.scratch.clear();
            self.scratch.reserve(self.terms.len());
            let mut starts = Vec::with_capacity(self.starts.len() / 2);
            let mut bounds = std::iter::once(0)
                .chain(self.starts.iter().copied())
                .chain([self.terms.len()])
                .collect::<Vec<_>>();
            if bounds.len() % 2 == 0 {
                bounds.push(self.terms.len());
            }
            for w in bounds.windows(3).step_by(2) {
                if w[0] > 0 {
                    starts.push(self.scratch.len());
                }
                merge(
                    &self.terms[w[0]..w[1]],
                    &self.terms[w[1]..w[2]],
                    &mut self.scratch,
                );
            }
            std::mem::swap(&mut self.terms, &mut self.scratch);
            self.starts = starts;
        }
        &self.terms
    }
}

fn merge(mut a: &[Term], mut b: &[Term], out: &mut Vec<Term>) {
    while let (Some(x), Some(y)) = (a.first(), b.first()) {
        match x.1.cmp(&y.1) {
            Ordering::Less => {
                out.push(*x);
                a = &a[1..];
            }
            Ordering::Greater => {
                out.push(*y);
                b = &b[1..];
            }
            Ordering::Equal => {
                out.push((x.0 + y.0, x.1));
                a = &a[1..];
                b = &b[1..];
            }
        }
    }
    out.extend_from_slice(a);
    out.extend_from_slice(b);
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
    let mut buf = Runs::default();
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
                buf.append([(k, var)]);
                continue;
            };
            if k.is_one() {
                buf.append(ready[j].iter().copied());
            } else {
                buf.append(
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
        let row = buf.compactify();
        // A root can outlive the conversion in a cached template. Keep
        // spare capacity from recycled intermediates out of those rows.
        ready[i] = if roots[i] {
            Lc(row.to_vec())
        } else {
            let mut slot = free.pop().unwrap_or_default();
            slot.0.extend_from_slice(row);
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
