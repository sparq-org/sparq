//! How each private wire of a program follows from earlier wires, read off
//! the public matrices.
use crate::{artifacts::Template, r1cs::Cs};
use ark_bn254::Fr;
use ark_ff::{AdditiveGroup, Field, One, Zero};
use std::any::TypeId;

/// Who can compute a wire alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// Every holder and every computing party.
    Public,
    /// The holder of this credential slot.
    Slot(usize),
    /// Nobody. The computing parties hold shares.
    Shared,
}
impl Class {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Public, c) | (c, Self::Public) => c,
            (a, b) if a == b => a,
            _ => Self::Shared,
        }
    }
}

/// The part of the relation that allocates the wires from here on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    Public,
    Slot(usize),
    Program,
}

#[derive(Default)]
struct Marks(Vec<(usize, Part)>);

pub(crate) fn watch(cs: &Cs) {
    if let Some(system) = cs.borrow() {
        system
            .cache_map
            .borrow_mut()
            .insert(TypeId::of::<Marks>(), Box::new(Marks::default()));
    }
}
/// No effect unless this constraint system is watched.
pub(crate) fn mark(cs: &Cs, part: Part) {
    let at = cs.num_witness_variables();
    if let Some(system) = cs.borrow() {
        if let Some(marks) = system
            .cache_map
            .borrow_mut()
            .get_mut(&TypeId::of::<Marks>())
            .and_then(|m| m.downcast_mut::<Marks>())
        {
            marks.0.push((at, part));
        }
    }
}
pub(crate) fn marks(cs: &Cs) -> Vec<(usize, Part)> {
    cs.borrow()
        .and_then(|s| {
            s.cache_map
                .borrow()
                .get(&TypeId::of::<Marks>())
                .and_then(|m| m.downcast_ref::<Marks>())
                .map(|m| m.0.clone())
        })
        .unwrap_or_default()
}

pub(crate) type Row = Vec<(Fr, usize)>;

#[derive(Clone, Debug)]
pub(crate) enum Rule {
    /// `out = a * b + c`.
    Product { out: usize, a: Row, b: Row, c: Row },
    /// The low bits of a value below `2^bits`.
    Bits { first: usize, bits: usize, value: Row },
    /// `out` is one if the value is not zero. The next wire is its inverse,
    /// or one.
    Nonzero { out: usize, value: Row },
    /// `out = value`.
    Linear { out: usize, value: Row },
    /// The prover chooses this wire.
    Hint { out: usize },
}

pub(crate) struct Tape {
    pub classes: Vec<Class>,
    pub rules: Vec<(Rule, Class)>,
}

fn scaled(row: &[(Fr, usize)], k: Fr, skip: impl Fn(usize) -> bool) -> Row {
    row.iter()
        .filter(|(_, j)| !skip(*j))
        .map(|&(c, j)| (c * k, j))
        .collect()
}
fn unit(row: &[(Fr, usize)]) -> Option<Fr> {
    match row {
        [(k, 0)] => Some(*k),
        _ => None,
    }
}
fn coefficient(row: &[(Fr, usize)], j: usize) -> Fr {
    row.iter()
        .filter(|(_, k)| *k == j)
        .map(|(c, _)| *c)
        .sum()
}

impl Tape {
    pub fn new(t: &Template, marks: &[(usize, Part)]) -> Option<Self> {
        let [a, b, c] = t.matrices.as_slice() else {
            return None;
        };
        let mut classes = vec![Class::Public; t.variables];
        let mut last = vec![vec![]; t.variables];
        for i in 0..a.len() {
            let top = [&a[i], &b[i], &c[i]]
                .into_iter()
                .flatten()
                .map(|x| x.1)
                .max()
                .unwrap_or(0);
            last[top].push(i);
        }
        let part = |w: usize| {
            let at = marks.partition_point(|(start, _)| start + t.inputs <= w);
            at.checked_sub(1).map(|i| marks[i].1)
        };
        // A row that states a linear equation, as `row = 0`.
        let linear = |i: usize| -> Option<Row> {
            let (k, row) = match (unit(&a[i]), unit(&b[i])) {
                (Some(k), _) => (k, &b[i]),
                (_, Some(k)) => (k, &a[i]),
                _ => return None,
            };
            let mut out = scaled(row, k, |_| false);
            for &(v, j) in &c[i] {
                match out.iter_mut().find(|x| x.1 == j) {
                    Some(x) => x.0 -= v,
                    None => out.push((-v, j)),
                }
            }
            out.retain(|x| !x.0.is_zero());
            Some(out)
        };
        let boolean = |w: usize| {
            last[w].iter().any(|&i| {
                c[i].is_empty()
                    && [(&a[i], &b[i]), (&b[i], &a[i])].iter().any(|(x, y)| {
                        x.len() == 1
                            && x[0].1 == w
                            && y.len() == 2
                            && coefficient(y, w) == -coefficient(y, 0)
                    })
            })
        };
        let mut rules = vec![];
        let mut w = t.inputs;
        while w < t.variables {
            let rule = Self::nonzero(t, &last, w)
                .or_else(|| {
                    if !boolean(w) {
                        return None;
                    }
                    let mut end = w + 1;
                    let mut found = None;
                    while end < t.variables && end - w < 256 && boolean(end) {
                        end += 1;
                        for &i in &last[end - 1] {
                            let Some(row) = linear(i) else { continue };
                            let k = coefficient(&row, w);
                            let mut power = k;
                            let digits = !k.is_zero()
                                && (w..end).all(|j| {
                                    let same = coefficient(&row, j) == power;
                                    power.double_in_place();
                                    same
                                });
                            if digits {
                                found = Some((end - w, row, k));
                            }
                        }
                    }
                    let (bits, row, k) = found?;
                    Some(Rule::Bits {
                        first: w,
                        bits,
                        value: scaled(&row, -k.inverse()?, |j| (w..w + bits).contains(&j)),
                    })
                })
                .or_else(|| {
                    last[w].iter().find_map(|&i| {
                        let k = coefficient(&c[i], w);
                        if k.is_zero()
                            || !coefficient(&a[i], w).is_zero()
                            || !coefficient(&b[i], w).is_zero()
                        {
                            return None;
                        }
                        let k = k.inverse()?;
                        Some(Rule::Product {
                            out: w,
                            a: scaled(&a[i], k, |_| false),
                            b: b[i].clone(),
                            c: scaled(&c[i], -k, |j| j == w),
                        })
                    })
                })
                .or_else(|| {
                    last[w].iter().find_map(|&i| {
                        let row = linear(i)?;
                        let k = coefficient(&row, w).inverse()?;
                        Some(Rule::Linear {
                            out: w,
                            value: scaled(&row, -k, |j| j == w),
                        })
                    })
                })
                .unwrap_or(Rule::Hint { out: w });
            let (first, width) = match &rule {
                Rule::Bits { first, bits, .. } => (*first, *bits),
                Rule::Nonzero { out, .. } => (*out, 2),
                Rule::Product { out, .. } | Rule::Linear { out, .. } | Rule::Hint { out } => {
                    (*out, 1)
                }
            };
            let class = match (part(w)?, &rule) {
                (Part::Public, _) => Class::Public,
                (Part::Slot(i), Rule::Hint { .. }) => Class::Slot(i),
                (Part::Program, Rule::Hint { .. }) => Class::Shared,
                _ => rule
                    .reads()
                    .fold(Class::Public, |k, j| k.join(classes[j])),
            };
            for j in first..first + width {
                classes[j] = class;
            }
            rules.push((rule, class));
            w = first + width;
        }
        Some(Self { classes, rules })
    }

    // The rows `x * inverse = nonzero` and `x * (1 - nonzero) = 0`.
    fn nonzero(t: &Template, last: &[Vec<usize>], w: usize) -> Option<Rule> {
        let [a, b, c] = t.matrices.as_slice() else {
            return None;
        };
        let find = |i: usize| {
            [(&a[i], &b[i]), (&b[i], &a[i])]
                .into_iter()
                .find_map(|(x, y)| {
                    let hit = matches!(x.as_slice(), [(k, j)] if k.is_one() && *j == w + 1)
                        && matches!(c[i].as_slice(), [(k, j)] if k.is_one() && *j == w);
                    hit.then(|| y.clone())
                })
        };
        let value = last.get(w + 1)?.iter().find_map(|&i| find(i))?;
        if value.iter().any(|x| x.1 >= w) {
            return None;
        }
        let zero = last[w].iter().any(|&i| {
            c[i].is_empty()
                && [(&a[i], &b[i]), (&b[i], &a[i])]
                    .iter()
                    .any(|(x, y)| **x == value && coefficient(y, w) == -Fr::ONE && y.len() == 2)
        });
        zero.then_some(Rule::Nonzero { out: w, value })
    }
}
impl Rule {
    pub fn reads(&self) -> impl Iterator<Item = usize> + '_ {
        let rows: Vec<&Row> = match self {
            Self::Product { a, b, c, .. } => vec![a, b, c],
            Self::Bits { value, .. } | Self::Nonzero { value, .. } | Self::Linear { value, .. } => {
                vec![value]
            }
            Self::Hint { .. } => vec![],
        };
        rows.into_iter().flatten().map(|x| x.1)
    }
}

#[cfg(test)]
mod tests;
