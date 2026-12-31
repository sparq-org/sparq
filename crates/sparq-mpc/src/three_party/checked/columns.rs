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
                accumulate(
                    &mut sums,
                    x,
                    y,
                    &fact.values.a,
                    &fact.values.b,
                    n,
                    party.parallel_columns,
                );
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

// Each output owns a disjoint column. The same cross products are added
// modulo P, where addition is associative. Only public dimensions choose
// the split. The tape, exchanges and subsequent relations stay sequential.
fn accumulate(
    sums: &mut [u64],
    x: &[u64],
    y: &[u64],
    left: &[u64],
    right: &[u64],
    n: usize,
    parallel: bool,
) {
    if parallel && sums.len() >= rayon::current_num_threads().max(2) {
        sums.par_iter_mut().enumerate().for_each(|(j, total)| {
            let range = j * n..(j + 1) * n;
            *total = add(*total, cross_sum(x, y, &left[range.clone()], &right[range]));
        });
    } else {
        for (j, total) in sums.iter_mut().enumerate() {
            let a = &left[j * n..][..n];
            let b = &right[j * n..][..n];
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

#[test]
fn column_schedules_agree_across_chunk_and_worker_boundaries() {
    use super::super::math::P;

    for workers in [1, 4] {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .unwrap();
        pool.install(|| {
            for count in [1, 3, 4, 7] {
                for n in [CHUNK - 1, CHUNK, CHUNK + 1] {
                    let words = |len: usize, step: u64| {
                        (0..len)
                            .map(|i| P - 1 - i as u64 * step)
                            .collect::<Vec<_>>()
                    };
                    let (x, y) = (words(n, 3), words(n, 5));
                    let (a, b) = (words(n * count, 7), words(n * count, 11));
                    let mut expected = words(count, 13);
                    let mut actual = expected.clone();
                    accumulate(&mut expected, &x, &y, &a, &b, n, false);
                    accumulate(&mut actual, &x, &y, &a, &b, n, true);
                    assert_eq!(actual, expected);
                }
            }
        });
    }
}
