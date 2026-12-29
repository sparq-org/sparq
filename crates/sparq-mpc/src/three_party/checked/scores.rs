//! Tests of the match words and their use in weights and sums.
//! The same side formula feeds the direct sum, a resharing of bin
//! weights, or the first permutation of the row layout.

use rayon::prelude::*;

use super::super::{
    math::{add, mul, sub},
    party::{Field, Party},
    plan::{Plan, Weight},
    proof::{Binary, Element, Prime},
    query::{Fact, Register},
    tables::select,
};
use super::amount::{check_products, Amount};
use super::binary::{self, Binaries, Output};
use super::digits::Digits;
use super::lookup::{Lookup, Test};
use super::packed::Packed;
use super::relation::Build;
use super::wire::{next, prev, Board, Codec, Col, Range, Tape};
use crate::partial::MpcError;

pub(super) struct Scores<'a> {
    proofs: Binaries<'a>,
    // One entry per (join,fact table), in that order.
    pub(super) tables: Vec<Vec<Bins<'a>>>,
}

pub(super) struct Bins<'a> {
    pub(super) n: usize,
    values: &'a Field,
    columns: usize,
    absent: bool,
    local: Option<(usize, &'a Field)>,
    tests: Vec<Match>,
}

struct Match {
    lookup: Lookup,
    kv: Vec<[Col; 2]>,
    pair: Option<Amount>,
}

impl<'a> Scores<'a> {
    pub(super) fn compute(
        board: &mut Board,
        party: &mut Party,
        plan: &Plan,
        facts: &'a [Fact],
        registers: &'a [Vec<Register>],
    ) -> Result<Self, MpcError> {
        let columns = if plan.sums_with_tests() {
            plan.sums() * plan.query.groups
        } else {
            0
        };
        let mut tables: Vec<Vec<_>> = plan
            .sizes
            .iter()
            .enumerate()
            .map(|(join, size)| {
                facts
                    .iter()
                    .enumerate()
                    .map(|(f, fact)| Bins {
                        n: size.bins,
                        values: &fact.values,
                        columns,
                        absent: plan.steps[join].weight == Weight::Absent,
                        local: if plan.needs_rows() {
                            fact.own
                                .iter()
                                .find(|(j, _)| *j == join)
                                .map(|(_, v)| (plan.dealer(f, join), v))
                        } else {
                            None
                        },
                        tests: vec![],
                    })
                    .collect()
            })
            .collect();
        let mut proofs = Binaries::default();
        let jobs = binary::matches(board, party, plan, facts, registers, &mut proofs)?;
        for mut job in jobs {
            let table = &mut tables[job.join][job.fact];
            let words = job.factors.pop().expect("the binary product is complete");
            let mut matches = vec![];
            for r in job.ranges {
                let lookup = Lookup::start(board, r, Test::Match, &words.mine);
                let [x, y] = lookup.k.unwrap();
                let kv = (0..columns)
                    .map(|j| {
                        r.split(board, "match.kappa-v", Codec::Field, false, |t, i| {
                            let k = add(t.at(x, i), t.at(y, i));
                            let at = j * table.n + r.start + i;
                            mul(k, add(table.values.a[at], table.values.b[at]))
                        })
                    })
                    .collect();
                let pair = job.amount.as_ref().map(|(bits, a)| {
                    Amount::start(board, &lookup, *bits, a, table.values, columns)
                });
                matches.push(Output {
                    r,
                    hidden: lookup.input,
                    dealer: lookup.targets[0],
                    amount: pair.as_ref().map(|a| (a.input, a.s)),
                });
                table.tests.push(Match { lookup, kv, pair });
            }
            words.consume(matches, &mut proofs);
        }
        board.exchange(party)?;
        for level in 0..3 {
            for table in tables.iter_mut().flatten() {
                for m in &mut table.tests {
                    m.lookup.send(board, level);
                    if let Some(amount) = &mut m.pair {
                        match level {
                            0 => amount.convert(board, m.lookup.r),
                            1 => amount.mask(board, m.lookup.r),
                            _ => {}
                        }
                    }
                }
            }
            board.exchange(party)?;
        }
        Ok(Self { proofs, tables })
    }

    pub(super) fn binary<'t>(&'t self, ctx: &mut Build<'t, Binary>, packed: &mut Packed<'t>) {
        self.proofs.relations(ctx);
        for m in self.tables.iter().flatten().flat_map(|b| &b.tests) {
            packed.equality(ctx, &m.lookup);
            if let Some(pair) = &m.pair {
                pair.binary(ctx, m.lookup.r);
            }
        }
    }

    pub(super) fn prime<'t>(&self, ctx: &mut Build<'t, Prime>, panels: &mut Digits<'t>) {
        let a = ctx.access;
        for table in self.tables.iter().flatten() {
            for m in &table.tests {
                let r = m.lookup.r;
                if a.c == r.dealer {
                    let k = m.lookup.k.unwrap();
                    let alpha = ctx.weights(r.n);
                    let [f, s] = r.sides();
                    ctx.rows(r.n, 1, |i, row| {
                        let [x, y] = m.lookup.levels[2].pads.map(|v| a.t.at(v, i));
                        row.bit(f, s, alpha[i], x, y);
                        row.local(f, alpha[i].scale(a.t.at(k[0], i)));
                        row.local(s, alpha[i].scale(a.t.at(k[1], i)));
                    });
                    for (j, &kv) in m.kv.iter().enumerate() {
                        let value = |part, i| {
                            a.value(table.values, [f, s][part], j * table.n + r.start + i)
                        };
                        if let Some(p) = &m.pair {
                            // κv, μv and (κμ)v use exactly the same v.
                            check_products(
                                ctx,
                                r,
                                [(kv, k), (p.mv[j], p.mu), (p.kmv[j], p.km)],
                                value,
                            );
                        } else {
                            check_products(ctx, r, [(kv, k)], value);
                        }
                    }
                }
                if let Some(pair) = &m.pair {
                    pair.prime(ctx, panels, &m.lookup);
                }
            }
        }
    }
}

/// A direct pair-count sum has one public coefficient for the whole
/// column. Its six cross terms per bin therefore stay in the subfield
/// until the first fold.
pub(super) struct Direct<'a> {
    pub(super) n: usize,
    pub(super) weight: Prime,
    pub(super) reverse: bool,
    dealer: [&'a [u64]; 7],
    peer: [&'a [u64]; 5],
    absent: bool,
    first: bool,
}

impl Direct<'_> {
    // [k, μ, κμ] and the dealer parts of
    // A * select(h, mine, κv) - select(h, μv, κμv).
    pub(super) fn dealer(&self, i: usize) -> [u64; 6] {
        let [k, mu, km, mine, kv, mv, kmv] = self.dealer.map(|s| s[i]);
        [k, mu, km, mine, kv, sub(add(kmv, kmv), mv)]
    }

    fn inputs(&self, i: usize) -> (u64, u64, u64) {
        let [x, y, u, w, v] = self.peer.map(|s| s[i]);
        (x ^ y ^ u64::from(self.absent), add(u, w), v)
    }

    pub(super) fn peer(&self, i: usize) -> [u64; 6] {
        let (h, a, v) = self.inputs(i);
        direct_terms(h, a, v)
    }

    fn local(&self, part: usize) -> Prime {
        // Subtract the constant -κμv and the first side's hAv.
        if part == 1 && !self.first {
            return Prime::default();
        }
        let value = (0..self.n)
            .into_par_iter()
            .with_min_len(4096)
            .map(|i| {
                if part == 0 {
                    self.dealer[6][i]
                } else {
                    let (h, a, v) = self.inputs(i);
                    sub(0, mul(a, v) * h)
                }
            })
            .reduce(|| 0, add);
        self.weight.scale(value)
    }
}

// With S=1-2h, the peer contributes [SAv, -hv, -Sv, hA, SA, h].
fn direct_terms(h: u64, a: u64, v: u64) -> [u64; 6] {
    let signed = |x| select(h, 0, x);
    [
        signed(mul(a, v)),
        sub(0, h * v),
        sub(0, signed(v)),
        h * a,
        signed(a),
        h,
    ]
}

/// The peer supplies the entire (possibly permuted) coefficient of
/// a row. Without a public column weight, emit the cross terms directly.
fn predicted(out: &mut [Prime], w: Prime, h: u64, a: u64, v: u64, first: bool) -> Prime {
    let wav = w.scale(mul(a, v));
    out[0] = wav.signed(h);
    if out.len() == 3 {
        out[1] = Prime::default().sub(w.bit(h));
        out[2] = Prime::default().sub(w.signed(h));
    } else if out.len() == 2 {
        out[1] = w.bit(h);
    }
    if first {
        Prime::default().sub(wav.bit(h))
    } else {
        Prime::default()
    }
}

impl Bins<'_> {
    /// Sum over tested registers. For rows, include the local pair
    /// amount on the same two sides as the tested weights.
    pub(super) fn compute(&self, board: &Board) -> Vec<u64> {
        let t = &board.tape;
        let mut out = vec![
            0;
            if self.columns == 0 {
                self.n
            } else {
                self.columns
            }
        ];
        for m in &self.tests {
            let r = m.lookup.r;
            if board.id == r.dealer {
                continue;
            }
            let side = r.index(board.id);
            if self.columns == 0 {
                out[r.start..][..r.n]
                    .par_iter_mut()
                    .with_min_len(1024)
                    .enumerate()
                    .for_each(|(i, w)| {
                        *w = add(*w, self.chosen(t, m, side, i, 0));
                    });
            } else {
                for (j, total) in out.iter_mut().enumerate() {
                    let sum = (0..r.n)
                        .into_par_iter()
                        .with_min_len(1024)
                        .map(|i| self.chosen(t, m, side, i, j))
                        .reduce(|| 0, add);
                    *total = add(*total, sum);
                }
            }
        }
        if let Some((d, own)) = self.local {
            if board.id != d {
                for (i, x) in out.iter_mut().enumerate() {
                    *x = add(*x, own.b[i]);
                    if board.id == next(d) {
                        *x = add(*x, own.a[i]);
                    }
                }
            }
        }
        out
    }

    fn chosen(&self, t: &Tape, m: &Match, side: usize, i: usize, column: usize) -> u64 {
        let h = m.lookup.hidden(t, i) ^ u64::from(self.absent);
        let k = t.at(m.lookup.k.unwrap()[side], i);
        let first = side == 0;
        let amount = if let Some(pair) = &m.pair {
            let a = pair.public(t, i);
            let (mu, km) = (t.at(pair.mu[side], i), t.at(pair.km[side], i));
            select(h, sub(if first { a } else { 0 }, mu), sub(mul(k, a), km))
        } else {
            select(h, u64::from(first), k)
        };
        if self.columns == 0 {
            return amount;
        }
        let at = column * self.n + m.lookup.r.start + i;
        let (common, mine) = if first {
            (self.values.b[at], self.values.a[at])
        } else {
            (self.values.a[at], self.values.b[at])
        };
        let kv = t.at(m.kv[column][side], i);
        let local = if let Some(pair) = &m.pair {
            let a = pair.public(t, i);
            select(
                h,
                sub(mul(a, mine), t.at(pair.mv[column][side], i)),
                sub(mul(a, kv), t.at(pair.kmv[column][side], i)),
            )
        } else {
            select(h, mine, kv)
        };
        add(mul(amount, common), local)
    }

    /// Only column sums have a public coefficient available to both
    /// verifiers. A permuted weight must stay entirely on the peer.
    pub(super) fn direct<'a>(
        &'a self,
        ctx: &mut Build<'a, Prime>,
        alpha: &[Prime],
        panels: &mut Digits<'a>,
    ) {
        if self.tests.first().is_none_or(|m| m.pair.is_none()) {
            self.predict(ctx, alpha);
            return;
        }
        let access = ctx.access;
        let t = access.t;
        for m in &self.tests {
            let r = m.lookup.r;
            let d = r.dealer;
            if d == access.c {
                continue;
            }
            let side = r.index(access.c);
            let peer = r.sides()[1 - side];
            let p = m
                .pair
                .as_ref()
                .expect("all registers of the join use its pair weight");
            ctx.wide += r.n * self.columns;
            if ctx.count {
                continue;
            }
            let [h0, h1] = m.lookup.levels[2].answers.unwrap().map(|v| t.read(v));
            let [a0, a1] = p.masked.unwrap().map(|v| t.read(v));
            let read = |pair: [Col; 2]| t.read(pair[side]);
            for (j, &weight) in alpha[..self.columns].iter().enumerate() {
                let value = |who| {
                    let values = access.part(self.values, who);
                    if values.is_empty() {
                        values
                    } else {
                        &values[j * self.n + r.start..][..r.n]
                    }
                };
                let column = Direct {
                    n: r.n,
                    weight,
                    reverse: d == prev(access.c),
                    absent: self.absent,
                    first: side == 0,
                    dealer: [
                        read(m.lookup.k.unwrap()),
                        read(p.mu),
                        read(p.km),
                        value(d),
                        read(m.kv[j]),
                        read(p.mv[j]),
                        read(p.kmv[j]),
                    ],
                    peer: [h0, h1, a0, a1, value(peer)],
                };
                if access.id == d {
                    ctx.local(d, column.local(0));
                }
                if access.id == peer {
                    ctx.local(peer, column.local(1));
                }
                panels.0.push(super::digits::Panel::Direct(column));
            }
        }
    }

    /// The coefficient is either public or held by the other side
    /// after moving the spread permutation to it. Keep it on that side
    /// of every cross term.
    pub(super) fn predict(&self, ctx: &mut Build<Prime>, alpha: &[Prime]) {
        let access = ctx.access;
        let (c, t) = (access.c, access.t);
        for m in &self.tests {
            let Range {
                dealer: d,
                n,
                start,
            } = m.lookup.r;
            if d == c {
                continue;
            }
            let side = m.lookup.r.index(c);
            let peer = m.lookup.r.sides()[1 - side];
            let terms = if self.columns > 0 {
                2
            } else if m.pair.is_some() {
                3
            } else {
                1
            };
            for j in 0..self.columns.max(1) {
                ctx.half_rows(n, terms, d, |i, part, claim, out| {
                    let at = j * self.n + start + i;
                    if part == 0 {
                        // Dealer. The constant y of select(h,x,y) is
                        // local and h*(x-2y) needs one cross term.
                        out[0] = Prime(t.at(m.lookup.k.unwrap()[side], i), 0);
                        if let Some(p) = &m.pair {
                            out[1] = Prime(t.at(p.mu[side], i), 0);
                            out[2] = Prime(t.at(p.km[side], i), 0);
                        }
                        if self.columns == 0 {
                            return Prime::default();
                        }
                        let mine = access.value(self.values, d, at);
                        let kv = t.at(m.kv[j][side], i);
                        out[1] = Prime(sub(mine, add(kv, kv)), 0);
                        if claim {
                            alpha[j].scale(sub(0, kv))
                        } else {
                            Prime::default()
                        }
                    } else {
                        // Peer. A row weight is the same expression with
                        // v=1 and no column terms. Only this side needs
                        // the coefficient from a spread permutation.
                        let h = m.lookup.hidden(t, i) ^ u64::from(self.absent);
                        let a = m.pair.as_ref().map_or(1, |p| p.public(t, i));
                        let v = if self.columns == 0 {
                            1
                        } else {
                            access.value(self.values, peer, at)
                        };
                        let w = alpha[if self.columns == 0 { start + i } else { j }];
                        predicted(out, w, h, a, v, claim && side == 0)
                    }
                });
            }
        }
        if let Some((d, v)) = self.local {
            if c == d {
                return;
            }
            let peer = if c == next(d) { prev(d) } else { next(d) };
            ctx.rows(self.n, 1, |i, row| {
                let w = alpha.get(i).copied().unwrap_or_default();
                if c == next(d) {
                    row.local(peer, w.scale(sub(0, access.value(v, peer, i))));
                }
                row.cross(d, Prime(access.value(v, d, i), 0), w);
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::three_party::math::Stream;

    #[test]
    fn direct_fold_matches_six_separate_terms() {
        use super::super::digits::{tests::check, Panel, K};
        let mut rng = Stream::for_test(4314);
        let zero = Prime::default();
        for n in [1, 2, 7, 8, 9, 37, 4097] {
            let dealer: [Vec<u64>; 7] = std::array::from_fn(|_| rng.field(n));
            let mut peer: [Vec<u64>; 5] = std::array::from_fn(|_| rng.field(n));
            for bits in &mut peer[..2] {
                for v in bits {
                    *v &= 1;
                }
            }
            let weight = Prime::draw(&mut rng, 1)[0];
            for reverse in [true, false] {
                let col = Direct {
                    n,
                    weight,
                    first: !reverse,
                    reverse,
                    absent: reverse,
                    dealer: dealer.each_ref().map(Vec::as_slice),
                    peer: peer.each_ref().map(Vec::as_slice),
                };
                let mut columns = Vec::new();
                let mut local = [zero; 2];
                for i in 0..n {
                    let [k, mu, km, mine, kv, mv, kmv] = dealer.each_ref().map(|v| v[i]);
                    let [x, y, u, w, v] = peer.each_ref().map(|v| v[i]);
                    let h = x ^ y ^ u64::from(reverse);
                    let sign = sub(1, 2 * h);
                    let a = add(u, w);
                    let mut row = [[zero; K]; 2];
                    for (j, z) in [k, mu, km, mine, kv, sub(mul(2, kmv), mv)]
                        .into_iter()
                        .enumerate()
                    {
                        row[0][j] = Prime(z, 0);
                    }
                    for (j, z) in [
                        mul(mul(sign, a), v),
                        sub(0, mul(h, v)),
                        sub(0, mul(sign, v)),
                        mul(h, a),
                        mul(sign, a),
                        h,
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        row[1][j] = weight.scale(z);
                    }
                    local[0] = local[0].add(weight.scale(kmv));
                    if !reverse {
                        local[1] = local[1].sub(weight.scale(mul(mul(h, a), v)));
                    }
                    if reverse {
                        row.reverse();
                    }
                    columns.push(row);
                }
                assert_eq!([col.local(0), col.local(1)], local);
                check(Panel::Direct(col), columns, Prime::draw(&mut rng, 1)[0]);
            }
        }
    }

    #[test]
    fn side_terms_match_the_summand() {
        let mut rng = Stream::for_test(7519);
        for n in [1, 2, 7, 32, 89] {
            let weights = Prime::draw(&mut rng, n);
            let values = rng.field(9 * n);
            for (i, &w) in weights.iter().enumerate() {
                let [k, mu, km, mine, kv, mv, kmv, amount, value]: [u64; 9] =
                    values[9 * i..9 * i + 9].try_into().unwrap();
                for h in [0, 1] {
                    for first in [false, true] {
                        for (pair, column, count) in [
                            (false, false, 1),
                            (false, true, 2),
                            (true, false, 3),
                            (true, true, 6),
                        ] {
                            let a = if pair { amount } else { 1 };
                            let v = if column { value } else { 1 };
                            let mut out = vec![Prime::default(); count];
                            let local = if count == 6 {
                                out.copy_from_slice(&direct_terms(h, a, v).map(|x| w.scale(x)));
                                if first {
                                    w.scale(sub(0, mul(a, v) * h))
                                } else {
                                    Prime::default()
                                }
                            } else {
                                predicted(&mut out, w, h, a, v, first)
                            };
                            let mut d = vec![Prime(k, 0)];
                            let mut constant = 0;
                            if pair {
                                d.extend([Prime(mu, 0), Prime(km, 0)]);
                            }
                            if column {
                                let (x, y) = if pair {
                                    d.extend([Prime(mine, 0), Prime(kv, 0)]);
                                    (sub(0, mv), sub(0, kmv))
                                } else {
                                    (mine, kv)
                                };
                                d.push(Prime(sub(x, add(y, y)), 0));
                                constant = y;
                            }
                            let got = Prime::dot(&d, &out).sub(local).add(w.scale(constant));
                            let factor = if pair {
                                select(h, sub(if first { a } else { 0 }, mu), sub(mul(k, a), km))
                            } else {
                                select(h, u64::from(first), k)
                            };
                            let extra = if !column {
                                0
                            } else if pair {
                                select(h, sub(mul(a, mine), mv), sub(mul(a, kv), kmv))
                            } else {
                                select(h, mine, kv)
                            };
                            assert_eq!(got, w.scale(add(mul(factor, v), extra)));
                        }
                    }
                }
            }
        }
    }
}
