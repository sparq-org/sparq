//! Both ways of summing in columns. With many columns each bin
//! weight is reshared once before the ordinary replicated product.

use rayon::prelude::*;

use super::super::{
    math::{add, cross_sum, sub, CHUNK},
    party::Party,
    plan::Plan,
    proof::{Element, Prime},
    query::Fact,
};
use super::end::Reshared;
use super::relation::Build;
use super::scores::Scores;
use super::wire::{next, prev, Board};
use crate::partial::MpcError;

pub(super) struct Columns {
    weights: Vec<Option<Reshared>>,
}

impl Columns {
    pub(super) fn sum(
        board: &mut Board,
        party: &mut Party,
        plan: &Plan,
        facts: &[Fact],
        scores: &Scores<'_>,
    ) -> Result<(Self, Vec<u64>), MpcError> {
        let n = plan.sizes[0].bins;
        let id = board.id;
        let mut sums = vec![0; plan.sums() * plan.query.groups];
        let mut weights = vec![];
        for (f, fact) in facts.iter().enumerate() {
            let mut reshared = None;
            if plan.tests[0].active.includes(f) {
                let v = scores.tables[0][f].compute(board);
                if plan.sums_with_tests() {
                    for (total, x) in sums.iter_mut().zip(v) {
                        *total = add(*total, x);
                    }
                } else {
                    reshared = Some(Reshared::start(board, "weights", &v));
                }
            } else {
                for (total, column) in sums.iter_mut().zip(fact.values.a.chunks_exact(n)) {
                    *total = column.iter().copied().fold(*total, add);
                }
            }
            for (_, local) in &fact.own {
                for (total, &x) in sums.iter_mut().zip(&local.a) {
                    *total = add(*total, x);
                }
            }
            weights.push(reshared);
        }
        if !plan.sums_with_tests() {
            board.exchange(party)?;
            for (fact, w) in facts.iter().zip(&weights) {
                let Some(w) = w else {
                    continue;
                };
                let (x, y) = (
                    board.tape.read(w.parts[id]),
                    board.tape.read(w.parts[next(id)]),
                );
                for (j, total) in sums.iter_mut().enumerate() {
                    let a = &fact.values.a[j * n..][..n];
                    let b = &fact.values.b[j * n..][..n];
                    let value = x
                        .par_chunks(CHUNK)
                        .zip(y.par_chunks(CHUNK))
                        .zip(a.par_chunks(CHUNK).zip(b.par_chunks(CHUNK)))
                        .map(|((x, y), (a, b))| cross_sum(x, y, a, b))
                        .reduce(|| 0, add);
                    *total = add(*total, value);
                }
            }
        }
        Ok((Self { weights }, sums))
    }

    pub(super) fn relations<'a>(
        &self,
        ctx: &mut Build<'a, Prime>,
        plan: &Plan,
        facts: &[Fact],
        scores: &'a Scores<'a>,
        alpha: &[Prime],
        panels: &mut super::digits::Digits<'a>,
    ) {
        let access = ctx.access;
        let c = access.c;
        let n = plan.sizes[0].bins;
        for (f, (fact, w)) in facts.iter().zip(&self.weights).enumerate() {
            let table = &scores.tables[0][f];
            if !plan.tests[0].active.includes(f) {
                ctx.rows(n * plan.sums() * plan.query.groups, 0, |i, row| {
                    row.local(
                        prev(c),
                        alpha[i / n].scale(sub(0, access.value(&fact.values, prev(c), i))),
                    )
                });
            } else if let Some(w) = w {
                let weights = w.relations(ctx);
                table.predict(ctx, &weights);
                // First combine the columns with the group coefficients.
                ctx.rows(n, 2, |i, row| {
                    let mut u = Prime::default();
                    let mut v = Prime::default();
                    for (j, &a) in alpha.iter().enumerate() {
                        u = u.add(a.scale(access.value(&fact.values, prev(c), j * n + i)));
                        v = v.add(a.scale(access.value(&fact.values, next(c), j * n + i)));
                    }
                    let x = access.t.at(w.parts[c], i);
                    let y = access.t.at(w.parts[next(c)], i);
                    row.local(prev(c), u.scale(sub(0, x)));
                    row.cross(prev(c), Prime(x, 0), v);
                    row.cross(prev(c), u, Prime(y, 0));
                });
            } else {
                table.direct(ctx, alpha, panels);
            }
            for (_, local) in &fact.own {
                ctx.rows(plan.sums() * plan.query.groups, 0, |i, row| {
                    row.local(
                        prev(c),
                        alpha[i].scale(sub(0, access.value(local, prev(c), i))),
                    )
                });
            }
        }
    }
}
