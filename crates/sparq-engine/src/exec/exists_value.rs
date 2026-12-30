//! EXISTS as a part of an expression.
//!
//! [`exists_join`](super::exists_join) drops the rows of a FILTER for a test
//! that is a conjunct of its own. In BIND, IF, `||`, ORDER BY or an aggregate,
//! the test is one part of a value. There the verdicts of all solutions become
//! a column, and the expression reads that column in place of the test.
//!
//! A verdict is only computed for the solutions that need it, as they would
//! when the expression is evaluated for each of them.

use super::exists_group::too_large;
use super::exists_join::{admits, batchable, matches};
use super::*;
use crate::algebra_walk::{all_expr, Visitor};

#[cfg(test)]
thread_local! {
    /// Solutions that were tested together, and OPTIONALs that collected pairs.
    pub(super) static TESTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static JOINED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Expressions without the tests that were batched, and the solutions with a
/// column for each of these.
pub(super) struct Resolved {
    pub(super) rows: Bindings,
    pub(super) exprs: Vec<Expression>,
}

pub(super) fn has_exists(e: &Expression) -> bool {
    struct WithoutExists;
    impl Visitor for WithoutExists {
        fn expression(&mut self, e: &Expression) -> bool {
            !matches!(e, Expression::Exists(_))
        }
    }
    !all_expr(e, &mut WithoutExists)
}

/// Can some test in `e` have one evaluation for all solutions?
pub(super) fn applies(b: &Bindings, e: &Expression) -> bool {
    struct Declined<'a>(&'a Bindings);
    impl Visitor for Declined<'_> {
        fn expression(&mut self, e: &Expression) -> bool {
            !matches!(e, Expression::Exists(p) if batchable(self.0, p))
        }
    }
    has_exists(e) && !all_expr(e, &mut Declined(b))
}

/// Compute the tests in `exprs` for the solutions `b`. The result keeps the
/// columns `keep` and those that the expressions read, or is `None` if every
/// test needs one evaluation per solution.
pub(super) fn resolve(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    exprs: &[&Expression],
    keep: &[Variable],
) -> Result<Option<Resolved>, String> {
    resolve_for(graph, local, b, None, exprs, keep)
}

/// [`resolve`] for the rows `on`. `None` stands for all rows.
fn resolve_for(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    on: Option<&[u32]>,
    exprs: &[&Expression],
    keep: &[Variable],
) -> Result<Option<Resolved>, String> {
    if b.rows.len() < 2
        || b.rows.len() >= Id::MAX as usize
        || !exprs.iter().any(|e| has_exists(e))
        || !exprs.iter().all(|e| admits(local, on.map_or(b.rows.len(), <[u32]>::len), e))
        || !exprs.iter().any(|e| applies(b, e))
    {
        return Ok(None);
    }
    let read = |v: &Variable| keep.contains(v) || exprs.iter().any(|e| expr_has_var(e, v));
    let rows = project(b, on, read)?;
    let mut tests = Tests {
        graph,
        local,
        width: rows.vars.len(),
        rows,
    };
    let exprs = exprs
        .iter()
        .map(|e| tests.resolve(e, None))
        .collect::<Result<_, _>>()?;
    Ok((tests.rows.vars.len() > tests.width).then_some(Resolved {
        rows: tests.rows,
        exprs,
    }))
}

/// Some rows and columns of `b`.
fn project(
    b: &Bindings,
    on: Option<&[u32]>,
    read: impl Fn(&Variable) -> bool,
) -> Result<Bindings, String> {
    let columns: Vec<usize> = (0..b.vars.len()).filter(|&c| read(&b.vars[c])).collect();
    let count = on.map_or(b.rows.len(), <[u32]>::len);
    let mut rows = Vec::with_capacity(count);
    for i in 0..count {
        if i.is_multiple_of(1024) {
            budget::check(0)?;
        }
        let row = &b.rows[on.map_or(i, |on| on[i] as usize)];
        rows.push(columns.iter().map(|&c| row[c]).collect::<Row>());
    }
    Ok(Bindings::unsorted(
        columns.iter().map(|&c| b.vars[c].clone()).collect(),
        rows,
    ))
}

/// Those of the rows `on` that pass a condition, if a test in it can be
/// batched. `None` stands for all rows.
pub(super) fn filter(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    on: Option<&[u32]>,
    condition: &Expression,
) -> Result<Option<Vec<u32>>, String> {
    let Some(Resolved { rows, exprs }) = resolve_for(graph, local, b, on, &[condition], &[])?
    else {
        return Ok(None);
    };
    let mut passing = passing(graph, local, &rows, None, &exprs[0])?;
    if let Some(on) = on {
        passing.iter_mut().for_each(|i| *i = on[*i as usize]);
    }
    Ok(Some(passing))
}

/// Can the condition of an OPTIONAL be tested for many pairs at once? They are
/// collected first, so there must not be far more of them than rows.
pub(super) fn tests_pairs(
    local: &LocalVocab,
    left: &Bindings,
    right: &Bindings,
    condition: &Expression,
) -> Result<bool, String> {
    let rows = left.rows.len().max(right.rows.len());
    if !has_exists(condition) || !admits(local, rows, condition) || rows < 2 || rows >= Id::MAX as usize {
        return Ok(false);
    }
    let (vars, shared, _) = join_layout(left, right);
    let (lcols, rcols): (Vec<usize>, Vec<usize>) = shared.into_iter().unzip();
    Ok(applies(&Bindings::unsorted(vars, Vec::new()), condition)
        // A pair then has the values of its left row.
        && !any_unbound(&left.rows, &lcols)
        && !any_unbound(&right.rows, &rcols)
        && !too_large(left, right)?)
}

/// The OPTIONAL of [`tests_pairs`]. `join` is the same OPTIONAL with another
/// condition, and returns the pairs of a left row next to each other.
pub(super) fn left_join(
    graph: &Graph,
    local: &LocalVocab,
    mut left: Bindings,
    mut right: Bindings,
    condition: &Expression,
    join: impl FnOnce(Bindings, Bindings, Option<&Expression>) -> Result<Bindings, String>,
) -> Result<Bindings, String> {
    #[cfg(test)]
    JOINED.set(JOINED.get() + 1);
    let and = |a, b| Expression::And(Box::new(a), Box::new(b));
    let (tests, others): (Vec<&Expression>, Vec<_>) = split_and(condition)
        .into_iter()
        .partition(|e| has_exists(e));
    let tests = tests.into_iter().cloned().reduce(and).expect("a test");
    let others = others.into_iter().cloned().reduce(and);
    // The number of the left row, and one that only pairs have.
    let number = left.vars.len();
    add_numbers(&mut left, "left");
    add_numbers(&mut right, "right");
    let mut b = join(left, right, others.as_ref())?;
    budget::check(b.rows.len())?;
    let is_pair = b.vars.len() - 1;
    let pairs: Vec<u32> = (0..b.rows.len())
        .filter(|&i| b.rows[i][is_pair] != NO_ID)
        .map(|i| i as u32)
        .collect();
    let passing = match filter(graph, local, &b, Some(&pairs), &tests)? {
        Some(rows) => rows,
        None => passing(graph, local, &b, Some(&pairs), &tests)?,
    };
    let mut keep = vec![false; b.rows.len()];
    passing.into_iter().for_each(|i| keep[i as usize] = true);
    // A left row without a passing pair stays once, in the place of its last pair.
    let mut passed = false;
    for (i, keep) in keep.iter_mut().enumerate() {
        passed |= *keep;
        let next = b.rows.get(i + 1);
        if next.is_none_or(|next| next[number] != b.rows[i][number]) {
            if !passed {
                b.rows[i][number + 1..].fill(NO_ID);
                *keep = true;
            }
            passed = false;
        }
    }
    let mut keep = keep.into_iter();
    b.retain_rows(|_| keep.next() == Some(true));
    b.vars.pop();
    b.vars.remove(number);
    for row in &mut b.rows {
        row.pop();
        row.remove(number);
    }
    Ok(b)
}

/// Add a column that is bound in those of the rows `on` that pass a test. The
/// result is the expression that reads it.
fn add_verdicts(b: &mut Bindings, on: Option<&[u32]>, passes: Vec<bool>) -> Expression {
    // No query can name this variable.
    let v = Variable::new_unchecked(format!(" exists {}", b.vars.len()));
    b.vars.push(v.clone());
    for row in &mut b.rows {
        row.push(NO_ID);
    }
    let yes = sparq_core::dict::inline_id_of_int(1).expect("a small integer");
    for (i, _) in passes.into_iter().enumerate().filter(|&(_, passes)| passes) {
        *b.rows[on.map_or(i, |on| on[i] as usize)]
            .last_mut()
            .expect("the new column") = yes;
    }
    Expression::Bound(v)
}

struct Tests<'a, 'd> {
    graph: &'a Graph,
    local: &'a LocalVocab<'d>,
    /// The solutions, with the verdicts of a test in each column after `width`.
    rows: Bindings,
    width: usize,
}

impl Tests<'_, '_> {
    /// Replace the tests in `e`, whose value the rows `on` need. `None` stands
    /// for all rows.
    fn resolve(&mut self, e: &Expression, on: Option<&[u32]>) -> Result<Expression, String> {
        use Expression as E;
        if !has_exists(e) {
            return Ok(e.clone());
        }
        let not = |e: &E| E::Not(Box::new(e.clone()));
        // An error is neither true nor false.
        let or_error = |e: E| E::Coalesce(vec![e, E::Literal(true.into())]);
        Ok(match e {
            E::Exists(p) => self.test(p, on)?.unwrap_or_else(|| e.clone()),
            E::Or(a, b) => {
                let a = self.resolve(a, on)?;
                let b = self.lazily(b, &or_error(not(&a)), on)?;
                E::Or(Box::new(a), Box::new(b))
            }
            E::And(a, b) => {
                let a = self.resolve(a, on)?;
                let b = self.lazily(b, &or_error(not(&not(&a))), on)?;
                E::And(Box::new(a), Box::new(b))
            }
            E::If(condition, a, b) => {
                let condition = self.resolve(condition, on)?;
                let a = self.lazily(a, &condition, on)?;
                let b = self.lazily(b, &not(&condition), on)?;
                E::If(Box::new(condition), Box::new(a), Box::new(b))
            }
            E::Coalesce(list) => {
                let mut done: Vec<E> = Vec::with_capacity(list.len());
                for e in list {
                    let before = Box::new(E::Coalesce(done.clone()));
                    let failed = or_error(E::Not(Box::new(E::SameTerm(before.clone(), before))));
                    done.push(match done.len() {
                        0 => self.resolve(e, on)?,
                        _ => self.lazily(e, &failed, on)?,
                    });
                }
                E::Coalesce(done)
            }
            E::Not(a) => E::Not(self.boxed(a, on)?),
            E::UnaryPlus(a) => E::UnaryPlus(self.boxed(a, on)?),
            E::UnaryMinus(a) => E::UnaryMinus(self.boxed(a, on)?),
            E::Equal(a, b) => E::Equal(self.boxed(a, on)?, self.boxed(b, on)?),
            E::SameTerm(a, b) => E::SameTerm(self.boxed(a, on)?, self.boxed(b, on)?),
            E::Greater(a, b) => E::Greater(self.boxed(a, on)?, self.boxed(b, on)?),
            E::GreaterOrEqual(a, b) => E::GreaterOrEqual(self.boxed(a, on)?, self.boxed(b, on)?),
            E::Less(a, b) => E::Less(self.boxed(a, on)?, self.boxed(b, on)?),
            E::LessOrEqual(a, b) => E::LessOrEqual(self.boxed(a, on)?, self.boxed(b, on)?),
            E::Add(a, b) => E::Add(self.boxed(a, on)?, self.boxed(b, on)?),
            E::Subtract(a, b) => E::Subtract(self.boxed(a, on)?, self.boxed(b, on)?),
            E::Multiply(a, b) => E::Multiply(self.boxed(a, on)?, self.boxed(b, on)?),
            E::Divide(a, b) => E::Divide(self.boxed(a, on)?, self.boxed(b, on)?),
            E::In(a, list) => E::In(self.boxed(a, on)?, self.all(list, on)?),
            E::FunctionCall(f, list) => E::FunctionCall(f.clone(), self.all(list, on)?),
            E::NamedNode(_) | E::Literal(_) | E::Variable(_) | E::Bound(_) => e.clone(),
        })
    }

    fn boxed(&mut self, e: &Expression, on: Option<&[u32]>) -> Result<Box<Expression>, String> {
        self.resolve(e, on).map(Box::new)
    }

    fn all(&mut self, list: &[Expression], on: Option<&[u32]>) -> Result<Vec<Expression>, String> {
        list.iter().map(|e| self.resolve(e, on)).collect()
    }

    /// Resolve `e`, whose value only the rows that pass `needed` need.
    fn lazily(
        &mut self,
        e: &Expression,
        needed: &Expression,
        on: Option<&[u32]>,
    ) -> Result<Expression, String> {
        // Do not evaluate a test that stayed in `needed` once more for this.
        if !applies(&self.rows, e) || has_exists(needed) {
            return Ok(e.clone());
        }
        let on = passing(self.graph, self.local, &self.rows, on, needed)?;
        self.resolve(e, Some(&on))
    }

    /// The column that has the verdicts of a test, or `None` to keep the test.
    fn test(&mut self, p: &GraphPattern, on: Option<&[u32]>) -> Result<Option<Expression>, String> {
        // A single evaluation is as good for a single solution.
        if on.map_or(self.rows.rows.len(), <[u32]>::len) < 2 {
            return Ok(None);
        }
        let outer = project(&self.rows, on, |v| pattern_has_var(p, v))?;
        if !batchable(&outer, p) {
            return Ok(None);
        }
        let Some(found) = matches(self.graph, self.local, &outer, p)? else {
            return Ok(None);
        };
        #[cfg(test)]
        TESTED.set(TESTED.get() + found.len());
        budget::check(0)?;
        Ok(Some(add_verdicts(&mut self.rows, on, found)))
    }
}

/// Those of the rows `on` that pass a condition, in the same order.
fn passing(
    graph: &Graph,
    local: &LocalVocab,
    b: &Bindings,
    on: Option<&[u32]>,
    condition: &Expression,
) -> Result<Vec<u32>, String> {
    let mut rows = project(b, on, |v| expr_has_var(condition, v))?;
    add_numbers(&mut rows, "row");
    apply_filter_scalar(graph, local, &mut rows, condition)?;
    let number = |row: &Row| *row.last().expect("the number") - 1;
    let rows = rows.rows.iter().map(number);
    Ok(rows.map(|i| on.map_or(i, |on| on[i as usize])).collect())
}

/// Add a column with the number of each row, from 1. It holds no terms, and
/// nothing reads it as such.
fn add_numbers(b: &mut Bindings, name: &str) {
    // No query can name this variable.
    b.vars.push(Variable::new_unchecked(format!(" {name}")));
    for (i, row) in b.rows.iter_mut().enumerate() {
        row.push(i as Id + 1);
    }
}
