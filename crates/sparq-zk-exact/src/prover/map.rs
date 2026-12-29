//! Intern *public* sparse linear forms by full equality at approval. Keep
//! indices into the original matrices so the plan owns no duplicate rows.
use crate::{artifacts::Template, Error, Result};
use ark_bn254::Fr;
use ark_ff::{AdditiveGroup, Field};
use ark_poly::EvaluationDomain;
use rayon::prelude::*;
use std::collections::HashMap;

pub(super) struct Rows {
    ids: Vec<[usize; 3]>,
    forms: Vec<(usize, usize)>,
}

pub(super) struct Checked(pub(super) Vec<Fr>, pub(super) Vec<Fr>, pub(super) Vec<Fr>);
impl Drop for Checked {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.0.zeroize();
        self.1.zeroize();
        self.2.zeroize();
    }
}

impl Rows {
    pub(super) fn bytes(&self) -> usize {
        self.ids.capacity() * size_of::<[usize; 3]>()
            + self.forms.capacity() * size_of::<(usize, usize)>()
    }
    pub(super) fn new(t: &Template) -> Result<Self> {
        let [a, b, c] = t.matrices.as_slice() else {
            return Err(Error::Plan);
        };
        if a.len() != b.len() || b.len() != c.len() {
            return Err(Error::Plan);
        }
        let mut seen = HashMap::new();
        let mut forms = Vec::new();
        let mut ids = Vec::with_capacity(a.len());
        for i in 0..a.len() {
            let mut row = [0; 3];
            for (j, id) in row.iter_mut().enumerate() {
                let terms = t.matrices[j][i].as_slice();
                if terms.iter().any(|&(_, index)| index >= t.variables) {
                    return Err(Error::Plan);
                }
                *id = match terms {
                    [] => t.variables,
                    [(v, k)] if *v == Fr::ONE => *k,
                    _ => *seen.entry(terms).or_insert_with(|| {
                        forms.push((j, i));
                        t.variables + forms.len()
                    }),
                };
            }
            ids.push(row);
        }
        Ok(Self { ids, forms })
    }

    pub(super) fn check(&self, t: &Template, z: &[Fr]) -> Result<Checked> {
        let values = zeroize::Zeroizing::new(
            self.forms
                .par_iter()
                .with_min_len(128)
                .map(|&(j, i)| {
                    let mut value = Fr::ZERO;
                    for &(v, k) in &t.matrices[j][i] {
                        if v == Fr::ONE {
                            value += z[k];
                        } else if v == -Fr::ONE {
                            value -= z[k];
                        } else {
                            value += v * z[k];
                        }
                    }
                    value
                })
                .collect::<Vec<_>>(),
        );
        let get = |id: usize| match id.cmp(&z.len()) {
            std::cmp::Ordering::Less => z[id],
            std::cmp::Ordering::Equal => Fr::ZERO,
            std::cmp::Ordering::Greater => values[id - z.len() - 1],
        };
        let n = t.domain.size();
        let m = self.ids.len();
        let mut rows = Checked(vec![Fr::ZERO; n], vec![Fr::ZERO; n], vec![Fr::ZERO; n]);
        let Checked(a, b, c) = &mut rows;
        // Preserve every row, even duplicate triples. Do not short-circuit
        // at the first failed constraint or report its position.
        let valid = self
            .ids
            .par_iter()
            .zip_eq(&mut a[..m])
            .zip_eq(&mut b[..m])
            .zip_eq(&mut c[..m])
            .with_min_len(256)
            .map(|(((&row, left), right), out)| {
                [*left, *right, *out] = row.map(get);
                *left * *right == *out
            })
            .reduce(|| true, |x, y| x & y);
        if !valid {
            return Err(Error::Proof);
        }
        // LibsnarkReduction appends the constant and public inputs to A.
        a[m..m + t.inputs].copy_from_slice(&z[..t.inputs]);
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ark_poly::GeneralEvaluationDomain;

    #[test]
    fn checks_every_row_including_repeated_forms() {
        let one = vec![(Fr::ONE, 0)];
        let sum = vec![(Fr::from(2), 1), (-Fr::ONE, 2), (Fr::ONE, 0)];
        let mut t = Template {
            inputs: 2,
            variables: 4,
            domain: GeneralEvaluationDomain::new(5).unwrap(),
            matrices: vec![
                vec![one.clone(), sum.clone(), sum.clone()],
                vec![vec![(Fr::ONE, 1)], vec![], one],
                vec![vec![(Fr::ONE, 2)], vec![], vec![(Fr::ONE, 3)]],
            ],
        };
        let rows = Rows::new(&t).unwrap();
        assert_eq!(rows.forms.len(), 1);
        let mut z = [Fr::ONE, Fr::from(9), Fr::from(9), Fr::from(10)];
        let Checked(a, b, c) = &rows.check(&t, &z).unwrap();
        assert_eq!(&a[..5], &[Fr::ONE, z[3], z[3], Fr::ONE, z[1]]);
        assert_eq!(&b[..3], &[z[1], Fr::ZERO, Fr::ONE]);
        assert_eq!(&c[..3], &[z[1], Fr::ZERO, z[3]]);
        for i in [1, 3] {
            z[i] += Fr::ONE;
            assert_eq!(rows.check(&t, &z).err(), Some(Error::Proof));
            z[i] -= Fr::ONE;
        }
        t.matrices[1][1] = vec![(Fr::ONE, 0)];
        assert_eq!(
            Rows::new(&t).unwrap().check(&t, &z).err(),
            Some(Error::Proof)
        );
        t.matrices[1][1] = vec![(Fr::ONE, 4)];
        assert_eq!(Rows::new(&t).err(), Some(Error::Plan));
        t.matrices[1].pop();
        assert_eq!(Rows::new(&t).err(), Some(Error::Plan));
        t.matrices.pop();
        assert_eq!(Rows::new(&t).err(), Some(Error::Plan));
    }
}
