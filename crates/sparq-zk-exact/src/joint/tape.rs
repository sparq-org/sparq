//! How each private wire of a program follows from earlier wires, read off
//! the public matrices.
use crate::{
    artifacts::Template,
    r1cs::{Cs, Wire},
};
use ark_bn254::Fr;
use ark_ff::{AdditiveGroup, BigInteger, Field, One, PrimeField, Zero};
use ark_relations::gr1cs::Variable;
use std::{any::TypeId, collections::BTreeMap};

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

/// The wires that hold the result, as rows over the columns of the matrices.
#[derive(Clone, Default)]
pub(crate) struct Outcome {
    pub answer: Row,
    /// The number of evaluated rows of a SELECT query. The cells are set
    /// only if there is one.
    pub rows: usize,
    /// The identity, the kind and the value of each cell.
    pub cells: Vec<[Row; 3]>,
}
impl Outcome {
    pub fn reads(&self) -> impl Iterator<Item = usize> + '_ {
        let cells = self.cells.iter().flatten().flatten();
        self.answer.iter().chain(cells).map(|x| x.1)
    }
}

/// Where each part begins, counted in private wires, and the result.
#[derive(Clone, Default)]
pub(crate) struct Marks {
    pub parts: Vec<(usize, Part)>,
    pub outcome: Outcome,
}

fn update(cs: &Cs, f: impl FnOnce(&mut Marks)) {
    if let Some(system) = cs.borrow() {
        if let Some(marks) = system
            .cache_map
            .borrow_mut()
            .get_mut(&TypeId::of::<Marks>())
            .and_then(|m| m.downcast_mut::<Marks>())
        {
            f(marks);
        }
    }
}
/// Record the marks of this constraint system. Without it, [`mark`] and
/// [`expose`] have no effect.
pub(crate) fn watch(cs: &Cs) {
    if let Some(system) = cs.borrow() {
        let marks = Box::new(Marks::default());
        let _ = system
            .cache_map
            .borrow_mut()
            .insert(TypeId::of::<Marks>(), marks);
    }
}
pub(crate) fn mark(cs: &Cs, part: Part) {
    let at = cs.num_witness_variables();
    update(cs, |m| m.parts.push((at, part)));
}
pub(crate) fn expose(cs: &Cs, f: impl FnOnce(&mut Outcome, &dyn Fn(&Wire) -> Row)) {
    // The closure may add linear forms, so it runs without a borrow.
    let mut outcome = None;
    update(cs, |m| outcome = Some(std::mem::take(&mut m.outcome)));
    if let Some(mut outcome) = outcome {
        f(&mut outcome, &|w| columns(cs, w));
        update(cs, |m| m.outcome = outcome);
    }
}
pub(crate) fn marks(cs: &Cs) -> Marks {
    let mut out = Marks::default();
    update(cs, |m| out = m.clone());
    out
}

// The linear form of a wire over the columns of the matrices. All instance
// columns are allocated before the first use.
fn columns(cs: &Cs, wire: &Wire) -> Row {
    let one = Variable::one();
    let (first, k) = match wire {
        Wire::Constant(k) => (one, *k),
        Wire::Var(a) => (a.variable, Fr::ONE),
    };
    let inputs = cs.num_instance_variables();
    let mut forms = BTreeMap::new();
    let mut out: BTreeMap<usize, Fr> = BTreeMap::new();
    let mut next = Some((first, k));
    while let Some((v, k)) = next {
        for (c, v) in cs.get_lc(v).unwrap_or_default().0 {
            if let Some(i) = v.get_lc_index() {
                *forms.entry(i).or_insert(Fr::ZERO) += c * k;
            } else if let Some(j) = v.get_variable_index(inputs) {
                *out.entry(j).or_default() += c * k;
            }
        }
        // A form refers only to earlier ones.
        next = forms.pop_last().map(|(i, k)| (Variable::symbolic_lc(i), k));
    }
    out.into_iter()
        .filter(|(_, k)| !k.is_zero())
        .map(|(j, k)| (k, j))
        .collect()
}

pub(crate) type Row = Vec<(Fr, usize)>;

#[derive(Clone, Debug)]
pub(crate) enum Rule {
    /// `out = a * b + c`.
    Product { out: usize, a: Row, b: Row, c: Row },
    /// The low bits of a value below `2^bits`.
    Bits {
        first: usize,
        bits: usize,
        value: Row,
    },
    /// `out` is one if the value is not zero. The next wire is its inverse,
    /// or one.
    Nonzero { out: usize, value: Row },
    /// `out = value`.
    Linear { out: usize, value: Row },
    /// The prover chooses this wire.
    Hint { out: usize },
}

/// How one run of wires gets its values.
pub(crate) struct Entry {
    pub rule: Rule,
    pub class: Class,
    /// It depends on the released result, so it comes after the opening.
    pub late: bool,
    /// Its value comes from the ordinary synthesis and not from the rule.
    pub native: bool,
}

pub(crate) struct Tape {
    pub entries: Vec<Entry>,
    /// The columns that depend on the released result.
    pub late: Vec<bool>,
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
    row.iter().filter(|(_, k)| *k == j).map(|(c, _)| *c).sum()
}

impl Tape {
    /// `result` lists the public columns that nobody knows before the opening.
    pub fn new(t: &Template, marks: &[(usize, Part)], result: &[usize]) -> Option<Self> {
        let [a, b, c] = t.matrices.as_slice() else {
            return None;
        };
        let mut classes = vec![Class::Public; t.variables];
        let mut late = vec![false; t.variables];
        for &j in result {
            late[j] = true;
        }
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
                            && !coefficient(y, w).is_zero()
                            && coefficient(y, w) == -coefficient(y, 0)
                    })
            })
        };
        let mut entries = vec![];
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
            let (first, width) = rule.span();
            let part = part(w)?;
            let read = rule.reads().fold(Class::Public, |k, j| k.join(classes[j]));
            let after = rule.reads().any(|j| late[j]);
            let class = match (part, &rule) {
                (Part::Public, _) => Class::Public,
                (Part::Slot(i), Rule::Hint { .. }) => Class::Slot(i),
                (Part::Program, Rule::Hint { .. }) => return None,
                // A holder contributes once, before the result is known.
                _ if after && read != Class::Public => Class::Shared,
                _ => read,
            };
            let native = match part {
                Part::Public => true,
                Part::Slot(i) => class == Class::Slot(i),
                Part::Program => false,
            };
            if native && after {
                return None;
            }
            for j in first..first + width {
                classes[j] = class;
                late[j] = after;
            }
            entries.push(Entry {
                rule,
                class,
                late: after,
                native,
            });
            w = first + width;
        }
        Some(Self { entries, late })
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
/// See [`Rule::affine`].
pub(crate) struct Affine {
    pub k: Fr,
    pub x: Row,
    pub y: Row,
    pub extra: Fr,
    pub c: Row,
}

pub(crate) fn dot(row: &[(Fr, usize)], z: &[Fr]) -> Fr {
    row.iter().map(|&(k, j)| k * z[j]).sum()
}
impl Rule {
    /// The first wire that the rule sets, and how many.
    pub fn span(&self) -> (usize, usize) {
        match self {
            Self::Bits { first, bits, .. } => (*first, *bits),
            Self::Nonzero { out, .. } => (*out, 2),
            Self::Product { out, .. } | Self::Linear { out, .. } | Self::Hint { out } => (*out, 1),
        }
    }
    /// The rule as `(k * w + x) * y + extra * w + c` for the wire `w`, if it is
    /// a product with `w` in one factor only.
    pub fn affine(&self, w: usize) -> Option<Affine> {
        let Self::Product { a, b, c, .. } = self else {
            return None;
        };
        let (x, y) = match (coefficient(a, w).is_zero(), coefficient(b, w).is_zero()) {
            (false, true) => (a, b),
            (true, false) => (b, a),
            _ => return None,
        };
        let rest = |row: &Row| scaled(row, Fr::ONE, |j| j == w);
        Some(Affine {
            k: coefficient(x, w),
            x: rest(x),
            y: y.clone(),
            extra: coefficient(c, w),
            c: rest(c),
        })
    }
    /// Apply the rule to values in the clear.
    pub fn apply(&self, z: &mut [Fr]) {
        match self {
            Self::Product { out, a, b, c } => z[*out] = dot(a, z) * dot(b, z) + dot(c, z),
            Self::Linear { out, value } => z[*out] = dot(value, z),
            Self::Bits { first, bits, value } => {
                let v = dot(value, z).into_bigint();
                for i in 0..*bits {
                    z[first + i] = v.get_bit(i).into();
                }
            }
            Self::Nonzero { out, value } => {
                let v = dot(value, z);
                z[*out] = (!v.is_zero()).into();
                z[out + 1] = v.inverse().unwrap_or(Fr::ONE);
            }
            Self::Hint { .. } => {}
        }
    }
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
