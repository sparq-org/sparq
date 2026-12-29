//! Spread bin differences, restore weights in holder order, align
//! joins, multiply and select group ends. All maps of one kind and
//! all products of one level share a round.

use super::super::{
    math::{add, sub},
    party::Party,
    plan::{factors, Plan},
    proof::{Element, Prime},
    query::{differences, running_sums, Fact},
};
use super::map::{self, Map};
use super::product::Product;
use super::relation::Build;
use super::scores::Scores;
use super::wire::{next, prev, Board};
use crate::partial::MpcError;

type Maps<'a> = Vec<Vec<Option<Map<'a>>>>;

pub(super) struct Rows<'a> {
    spread: Maps<'a>,
    last: Maps<'a>,
    early: Vec<Vec<Product>>,
    products: Vec<Product>,
    markers: Vec<Vec<Map<'a>>>,
}

impl<'a> Rows<'a> {
    pub(super) fn sum(
        board: &mut Board,
        party: &mut Party,
        plan: &Plan,
        facts: &'a [Fact],
        scores: &Scores<'_>,
    ) -> Result<(Self, Vec<u64>), MpcError> {
        let id = board.id;
        let n = plan.wide_rows();
        let groups = plan.query.groups;
        let mut spread: Maps<'_> = facts
            .iter()
            .enumerate()
            .map(|(f, fact)| {
                fact.maps
                    .iter()
                    .enumerate()
                    .map(|(j, maps)| {
                        maps.as_ref().map(|[map, _]| {
                            let mut input = differences(&scores.tables[j][f].compute(board));
                            input.resize(map.from, 0);
                            Map::start(board, map, &input)
                        })
                    })
                    .collect()
            })
            .collect();
        board.exchange(party)?;
        let mut last: Maps<'_> = spread
            .iter_mut()
            .zip(facts)
            .map(|(first, fact)| {
                first
                    .iter_mut()
                    .zip(&fact.maps)
                    .map(|(m, maps)| {
                        m.as_mut().map(|m| {
                            let input = running_sums(&m.finish(board));
                            Map::start(board, &maps.as_ref().unwrap()[1], &input)
                        })
                    })
                    .collect()
            })
            .collect();
        board.exchange(party)?;
        let mut weights: Vec<Vec<Vec<u64>>> = last
            .iter_mut()
            .enumerate()
            .map(|(f, maps)| {
                maps.iter_mut()
                    .map(|m| match m {
                        Some(m) => m.finish(board),
                        None => vec![u64::from(id == next(plan.block(f))); n],
                    })
                    .collect()
            })
            .collect();

        // At most eight joins fit a plan. There can therefore be
        // only one level before the final value products.
        let mut early: Vec<Vec<Product>> = (0..facts.len()).map(|_| vec![]).collect();
        if plan.steps.len() > 3 {
            for (f, inputs) in weights.iter().enumerate() {
                let mut start = 0;
                for count in factors(inputs.len()) {
                    let group = &inputs[start..start + count];
                    early[f].push(Product::start(board, plan.block(f), group, 1, None));
                    start += count;
                }
            }
            board.exchange(party)?;
            for (inputs, level) in weights.iter_mut().zip(&early) {
                *inputs = level.iter().flat_map(|p| p.compute(board)).collect();
            }
        }
        let mut acc = 0;
        let mut products = vec![];
        for (f, (mut input, fact)) in weights.into_iter().zip(facts).enumerate() {
            let d = plan.block(f);
            let end = f + 1 == facts.len() || plan.block(f + 1) != d;
            for (a, b) in fact
                .values
                .a
                .chunks_exact(n)
                .zip(fact.values.b.chunks_exact(n))
            {
                input.push(if id == next(d) {
                    a.iter().zip(b).map(|(&u, &v)| add(u, v)).collect()
                } else if id == prev(d) {
                    b.to_vec()
                } else {
                    vec![0; n]
                });
            }
            let block = (!plan.sorts_groups()).then_some((&mut acc, end));
            products.push(Product::start(board, d, &input, plan.sums(), block));
        }
        board.exchange(party)?;
        let mut totals = vec![0; groups * plan.sums()];
        let mut markers = vec![];
        if plan.sorts_groups() {
            for (fact, p) in facts.iter().zip(&products) {
                let map = fact.markers.as_ref().unwrap();
                markers.push(
                    p.compute(board)
                        .into_iter()
                        .map(|v| Map::start(board, map, &running_sums(&v)))
                        .collect::<Vec<_>>(),
                );
            }
            board.exchange(party)?;
            for columns in &mut markers {
                for (j, map) in columns.iter_mut().enumerate() {
                    for (sum, x) in totals[j * groups..]
                        .iter_mut()
                        .zip(differences(&map.finish(board)))
                    {
                        *sum = add(*sum, x);
                    }
                }
            }
        } else {
            for p in &products {
                totals[0] = add(totals[0], p.compute(board)[0][0]);
            }
        }
        Ok((
            Self {
                spread,
                last,
                early,
                products,
                markers,
            },
            totals,
        ))
    }

    pub(super) fn relations(
        &self,
        ctx: &mut Build<Prime>,
        plan: &Plan,
        facts: &[Fact],
        scores: &Scores<'_>,
        alpha: &[Prime],
    ) {
        let a = ctx.access;
        let c = a.c;
        let n = plan.wide_rows();
        let g = plan.query.groups;
        // One coefficient for the full subset product across the block.
        let block = if !plan.sorts_groups() {
            ctx.draw(1)
        } else {
            vec![]
        };
        for (f, fact) in facts.iter().enumerate() {
            let d = plan.block(f);
            for j in 0..plan.steps.len() {
                if let Some(spread) = &self.spread[f][j] {
                    let bins = &scores.tables[j][f];
                    let mut x = spread.messages(ctx);
                    if c != plan.dealer(f, j) {
                        x.truncate(bins.n);
                        map::differences(&mut x);
                        bins.predict(ctx, &x);
                    }
                    drop(x);
                    let mut sums = self.last[f][j].as_ref().unwrap().messages(ctx);
                    map::suffix(&mut sums);
                    spread.predict(ctx, &sums);
                }
            }
            let mut inputs = vec![];
            for p in &self.early[f] {
                inputs.extend(p.messages(ctx, &[]));
            }
            let last = &self.products[f];
            let mut tail = last.messages(ctx, &block);
            if c != d {
                let values = tail.split_off(tail.len() - plan.sums());
                if self.early[f].is_empty() {
                    inputs.extend(tail);
                } else {
                    for (product, w) in self.early[f].iter().zip(tail) {
                        product.predict(ctx, 0, &w);
                    }
                }
                for (map, coefficient) in self.last[f].iter().zip(inputs) {
                    if let Some(map) = map {
                        map.predict(ctx, &coefficient);
                    } else if c == next(d) {
                        // An untested table has public weight one at P.
                        ctx.rows(n, 0, |i, row| {
                            row.local(d, Prime::default().sub(coefficient[i]))
                        });
                    }
                }
                for (j, w) in values.into_iter().enumerate() {
                    ctx.rows(n, 0, |i, row| {
                        let v = |peer| w[i].scale(sub(0, a.value(&fact.values, peer, j * n + i)));
                        row.local(d, v(d));
                        if c == next(d) {
                            row.local(prev(d), v(prev(d)));
                        }
                    });
                }
            }
            if plan.sorts_groups() {
                for (j, marker) in self.markers[f].iter().enumerate() {
                    let mut sums = marker.messages(ctx);
                    map::suffix(&mut sums);
                    last.predict(ctx, j, &sums);
                    let mut coeff = if ctx.count {
                        vec![]
                    } else {
                        alpha[j * g..][..g].to_vec()
                    };
                    map::differences(&mut coeff);
                    marker.predict(ctx, &coeff);
                }
            } else {
                last.predict(ctx, 0, alpha);
            }
        }
    }
}
