//! Match and amount words. A word is consumed once, either as an
//! input to a binary product or as the input to the final test.
//! Each consumption proves the summand and the two cancelling masks
//! against the actual messages on its dealer and side links.

use std::collections::BTreeMap;

use rayon::prelude::*;

use super::super::{
    math::MASK,
    party::{thirds, Field, Party},
    plan::{factors, Plan},
    proof::{product, Binary as B, Element, View},
    query::{Fact, Register},
    store,
};
use super::relation::{word_sum, Build};
use super::wire::{next, prev, ranges, Board, Codec::Bits, Col, Hidden, Range};
use crate::partial::MpcError;

#[derive(Clone, Copy)]
pub(super) struct Output {
    pub(super) r: Range,
    pub(super) hidden: Hidden,
    pub(super) dealer: [Col; 2],
    pub(super) amount: Option<(Hidden, [Col; 2])>,
}

/// The source of a vector of local summands.
enum Source<'a> {
    Store(Store<'a>),
    Products(Vec<Product>),
}

pub(super) struct Words<'a> {
    pub(super) mine: Vec<u64>,
    source: Source<'a>,
}

impl<'a> Words<'a> {
    pub(super) fn consume(self, outputs: Vec<Output>, proofs: &mut Binaries<'a>) {
        proofs.0.push((self.source, outputs));
    }
}

#[derive(Default)]
pub(super) struct Binaries<'a>(Vec<(Source<'a>, Vec<Output>)>);

impl Binaries<'_> {
    pub(super) fn relations(&self, ctx: &mut Build<B>) {
        // Defer expansion until all users of this register can be
        // transposed together. Other registers keep only their factors.
        let mut stores = BTreeMap::new();
        let mut products = Vec::new();
        for (source, outputs) in &self.0 {
            let n = outputs.iter().map(|o| o.r.n).sum();
            let weights = ctx.indexed(n);
            match source {
                Source::Store(s) => {
                    let (_, inputs) = stores.entry(s.id).or_insert_with(|| (s, Vec::new()));
                    inputs.push((s.rows, outputs, n, weights));
                }
                Source::Products(groups) => products.push((groups, outputs, n, weights)),
            }
        }
        for (store, inputs) in stores.into_values() {
            let inputs: Vec<_> = inputs
                .into_iter()
                .map(|(rows, outputs, n, weights)| {
                    let alpha = weights.expand(n);
                    Self::claims(ctx, outputs, &alpha);
                    (rows, alpha)
                })
                .collect();
            store.relations(ctx, &inputs);
        }
        // Store lengths and batch sizes are multiples of four. Emit
        // all of them before the arbitrary-length binary products.
        for (groups, outputs, n, weights) in products {
            let alpha = weights.expand(n);
            Self::claims(ctx, outputs, &alpha);
            for g in groups {
                g.relations(ctx, &alpha);
            }
        }
    }

    fn claims(ctx: &mut Build<B>, outputs: &[Output], alpha: &[B]) {
        let access = ctx.access;
        let t = access.t;
        let c = access.c;
        for &Output {
            r,
            hidden,
            dealer,
            amount,
        } in outputs
        {
            if ctx.count || access.view == View::Prover {
                continue;
            }
            let claim = word_sum(&alpha[r.start..][..r.n], |i| {
                // On each link use the mask and the actual message
                // for this summand. Only verifiers need local terms.
                let part = |h: Hidden, sent: [Col; 2]| {
                    if access.view == View::First {
                        let mask = t.at(h.masks[next(c)], i);
                        if c == r.dealer {
                            mask ^ t.at(sent[0], i)
                        } else if c == next(r.dealer) {
                            mask ^ t.at(h.sent[0], i)
                        } else {
                            mask
                        }
                    } else {
                        let mask = t.at(h.masks[c], i);
                        if c == r.dealer {
                            mask ^ t.at(sent[1], i)
                        } else if c == prev(r.dealer) {
                            mask ^ t.at(h.sent[1], i)
                        } else {
                            mask
                        }
                    }
                };
                let word = part(hidden, dealer);
                B(word, amount.map_or(0, |(h, d)| part(h, d)))
            });
            ctx.local(access.id, claim);
        }
    }
}

struct Store<'a> {
    // Join and register holder identify the shared columns.
    id: (usize, usize),
    rows: &'a Field,
    table: &'a Register,
    bucket: usize,
    step: usize,
}

impl<'a> Store<'a> {
    fn evaluate(&self, table: &Field, mask: u64) -> Vec<u64> {
        store::evaluate(
            self.step,
            self.bucket,
            (&self.rows.a, &self.rows.b),
            (&table.a, &table.b),
            mask,
        )
    }

    /// Each task owns an interval of columns and reads every bucket
    /// whose 128-bit window overlaps it. A window starts on a multiple
    /// of four. Both possible bucket sizes are multiples of four too.
    fn transpose(&self, inputs: &[(&[u64], &[B])], offset: usize, out: &mut [B]) {
        const COLS: usize = 4096;
        debug_assert_eq!(offset % 4, 0);
        out.par_chunks_mut(COLS)
            .enumerate()
            .for_each(|(chunk, out)| {
                out.fill(B::default());
                let start = offset + chunk * COLS;
                let end = start + out.len();
                let buckets = inputs[0].1.len() / self.bucket;
                let mut lo = 0;
                let mut hi = buckets;
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if store::start(mid, self.step) + 128 <= start {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                for &(rows, alpha) in inputs {
                    for u in lo..buckets {
                        let base = store::start(u, self.step);
                        if base >= end {
                            break;
                        }
                        let from = u * self.bucket;
                        for i in (from..from + self.bucket).step_by(4) {
                            let skip = start.saturating_sub(base);
                            let tile = &mut out[base + skip - start..(base + 128).min(end) - start];
                            B::add_rows(&rows[2 * i..2 * i + 8], &alpha[i..i + 4], skip, tile);
                        }
                    }
                }
            });
    }

    fn relations(&self, ctx: &mut Build<B>, inputs: &[(&Field, Vec<B>)]) {
        let a = ctx.access;
        let (own, after) = (prev(a.c), next(a.c));
        let len = self.table.matches.a.len();
        ctx.dense += 2 * len;
        if ctx.count {
            return;
        }
        // The same row bits select match and amount. Encode their two
        // GF(2^64) equations as the two coordinates of one GF(2^128)
        // equation *before* multiplying by the random bin weight. This
        // is injective, so a nonzero error in either word stays nonzero.
        // Cut each committed share before arithmetic, as in evaluation.
        let column = |peer, j| {
            B(
                a.value(&self.table.matches, peer, j) & MASK,
                self.table
                    .amounts
                    .as_ref()
                    .map_or(0, |(bits, v)| a.value(v, peer, j) & ((1 << bits) - 1)),
            )
        };
        // Let x,y be the two transposed rows and u,v the two store
        // shares. The prediction is x*u (local to the second verifier),
        // x*v and y*u. Write each cross straight into a batch to avoid
        // materialising another copy of the transposed columns.
        let mut local = B::default();
        for (row_peer, col_peer) in [(own, after), (after, own)] {
            let rows: Vec<_> = inputs
                .iter()
                .map(|(r, w)| (a.part(r, row_peer), w.as_slice()))
                .collect();
            ctx.batch.as_mut().unwrap().rows(len, 1, |start, _, p, q| {
                let (x, v) = if row_peer == own { (q, p) } else { (p, q) };
                if !x.is_empty() {
                    self.transpose(&rows, start, x);
                    if row_peer == own && a.view == View::Second {
                        local = local.add(word_sum(x, |i| column(own, start + i)));
                    }
                }
                v.par_iter_mut()
                    .with_min_len(4096)
                    .enumerate()
                    .for_each(|(i, x)| *x = column(col_peer, start + i));
            });
        }
        ctx.local(own, local);
    }
}

/// Products of all nonempty subsets of the dealer summands. The
/// singleton shares are checked at the point the input is consumed.
struct Product {
    r: Range,
    factors: Vec<Hidden>,
    subsets: Vec<[Col; 2]>,
}

impl Product {
    fn start(board: &mut Board, r: Range, input: &[Words<'_>]) -> Self {
        let factors = input
            .iter()
            .map(|v| Hidden::start(board, r, "binary.side", Bits(64), &v.mine))
            .collect::<Vec<_>>();
        let mut subsets = vec![];
        for set in 1usize..1 << input.len() {
            let rest = set & (set - 1);
            let bit = set - rest;
            let name = if rest == 0 {
                "binary.single"
            } else {
                "binary.product"
            };
            let shares = r.split(board, name, Bits(64), false, |t, i| {
                if rest == 0 {
                    factors[bit.trailing_zeros() as usize].1[i]
                } else {
                    let read = |[x, y]: [Col; 2]| t.at(x, i) ^ t.at(y, i);
                    product(read(subsets[rest - 1]), read(subsets[bit - 1]))
                }
            });
            subsets.push(shares);
        }
        Self {
            r,
            factors: factors.into_iter().map(|(h, _)| h).collect(),
            subsets,
        }
    }

    fn compute(&self, board: &Board, out: &mut [u64]) {
        if board.id == self.r.dealer {
            return;
        }
        let side = self.r.index(board.id);
        let t = &board.tape;
        out[self.r.start..][..self.r.n]
            .par_iter_mut()
            .with_min_len(1024)
            .enumerate()
            .for_each(|(i, v)| {
                let mut terms = [0; 16];
                terms[0] = u64::from(side == 0);
                for (term, shares) in terms[1..].iter_mut().zip(&self.subsets) {
                    *term = t.read(shares[side])[i];
                }
                for (j, h) in self.factors.iter().enumerate().rev() {
                    let x = h.xor(t, i);
                    for set in 0..1 << j {
                        terms[set] = terms[set | 1 << j] ^ product(terms[set], x);
                    }
                }
                *v = terms[0];
            });
    }

    fn relations(&self, ctx: &mut Build<B>, alpha: &[B]) {
        let a = ctx.access;
        let (t, d) = (a.t, self.r.dealer);
        if a.c == d {
            for set in 1..=self.subsets.len() {
                let rest = set & (set - 1);
                if rest == 0 {
                    continue;
                }
                let beta = ctx.weights(self.r.n);
                ctx.rows(self.r.n, 2, |i, row| {
                    let read = |s: usize| self.subsets[s - 1].map(|v| t.at(v, i));
                    let ([x, y], [u, v], [p, q]) = (read(rest), read(set - rest), read(set));
                    row.local(next(d), beta[i].scale(p ^ product(x, u)));
                    row.local(prev(d), beta[i].scale(q ^ product(y, v)));
                    row.cross(next(d), beta[i].scale(x), B(v, 0));
                    row.cross(next(d), beta[i].scale(u), B(y, 0));
                });
            }
        } else {
            let side = self.r.index(a.c);
            let peer = self.r.sides()[1 - side];
            let full = self.subsets.len();
            ctx.rows(self.r.n, full - 1, |i, row| {
                let mut products = [1; 16];
                for set in 1..=full {
                    let j = set.trailing_zeros() as usize;
                    products[set] = product(products[set & (set - 1)], self.factors[j].xor(t, i));
                }
                let weight = alpha[self.r.start + i];
                if side == 0 {
                    row.local(peer, weight.scale(products[full]));
                }
                for set in 1..full {
                    row.cross(
                        d,
                        B(t.at(self.subsets[set - 1][side], i), 0),
                        weight.scale(products[full ^ set]),
                    );
                }
                row.local(d, weight.scale(t.at(self.subsets[full - 1][side], i)));
            });
        }
    }
}

/// A tested fact table, against one amount register or a whole class.
pub(super) struct Job<'a> {
    pub(super) join: usize,
    pub(super) fact: usize,
    pub(super) ranges: Vec<Range>,
    pub(super) factors: Vec<Words<'a>>,
    pub(super) amount: Option<(usize, Vec<u64>)>,
    product_ranges: Vec<Range>,
}

fn start<'a>(plan: &Plan, facts: &'a [Fact], registers: &'a [Vec<Register>]) -> Vec<Job<'a>> {
    let mut jobs = vec![];
    for (join, (size, registered)) in plan.sizes.iter().zip(registers).enumerate() {
        let tests = &plan.tests[join];
        let bins = size.bins;
        for (f, fact) in facts.iter().enumerate() {
            let Some(row) = &fact.rows[join] else {
                continue;
            };
            let test_ranges = |batch: super::super::plan::Batch| {
                ranges(
                    bins,
                    bins * batch.index(f).expect("tested table"),
                    batch.ranges(bins, plan.needs_rows(), join),
                )
            };
            let mut group = vec![];
            for (register, &(holder, step)) in registered.iter().zip(&size.steps) {
                let batch = tests.batch(holder);
                if !batch.includes(f) {
                    continue;
                }
                let store = Store {
                    id: (join, holder),
                    rows: row,
                    table: register,
                    bucket: size.bucket,
                    step,
                };
                let mine = store.evaluate(&register.matches, MASK);
                let amount = register
                    .amounts
                    .as_ref()
                    .map(|(bits, v)| (*bits, store.evaluate(v, (1 << bits) - 1)));
                let words = Words {
                    mine,
                    source: Source::Store(store),
                };
                if amount.is_some() {
                    jobs.push(Job {
                        join,
                        fact: f,
                        ranges: test_ranges(batch),
                        factors: vec![words],
                        amount,
                        product_ranges: vec![],
                    });
                } else {
                    group.push(words);
                }
            }
            if !group.is_empty() {
                let class = tests
                    .classes
                    .iter()
                    .find(|x| x.factors == group.len())
                    .expect("factor class");
                let position = class.facts.binary_search(&f).expect("class contains table");
                jobs.push(Job {
                    join,
                    fact: f,
                    ranges: test_ranges(tests.active),
                    factors: group,
                    amount: None,
                    product_ranges: ranges(bins, bins * position, thirds(bins * class.facts.len())),
                });
            }
        }
    }
    jobs
}

/// All joins and all classes share each level's exchange.
pub(super) fn matches<'a>(
    board: &mut Board,
    party: &mut Party,
    plan: &Plan,
    facts: &'a [Fact],
    registers: &'a [Vec<Register>],
    proofs: &mut Binaries<'a>,
) -> Result<Vec<Job<'a>>, MpcError> {
    let mut jobs = start(plan, facts, registers);
    while jobs.iter().any(|j| j.factors.len() > 1) {
        let mut level = vec![];
        let mut counts = vec![];
        for job in &mut jobs {
            let count = job.factors.len();
            let mut inputs = std::mem::take(&mut job.factors).into_iter();
            for width in factors(count) {
                let input = inputs.by_ref().take(width).collect::<Vec<_>>();
                if width == 1 {
                    level.push((input.into_iter().next(), vec![]));
                    continue;
                }
                let groups = job
                    .product_ranges
                    .iter()
                    .map(|&r| Product::start(board, r, &input))
                    .collect::<Vec<_>>();
                for (j, words) in input.into_iter().enumerate() {
                    words.consume(
                        groups
                            .iter()
                            .map(|g| Output {
                                r: g.r,
                                hidden: g.factors[j],
                                dealer: g.subsets[(1 << j) - 1],
                                amount: None,
                            })
                            .collect(),
                        proofs,
                    );
                }
                level.push((None, groups));
            }
            counts.push(count.div_ceil(4));
        }
        board.exchange(party)?;
        let mut level = level.into_iter();
        for (job, count) in jobs.iter_mut().zip(counts) {
            for _ in 0..count {
                let (single, groups) = level.next().expect("product group");
                job.factors.push(single.unwrap_or_else(|| {
                    let mut mine = vec![0; plan.sizes[job.join].bins];
                    for group in &groups {
                        group.compute(board, &mut mine);
                    }
                    Words {
                        mine,
                        source: Source::Products(groups),
                    }
                }));
            }
        }
    }
    Ok(jobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::three_party::math::Stream;

    #[test]
    fn grouped_store_weights_match_one_bit_at_a_time() {
        let mut rng = Stream::for_test(457);
        // Include short windows and windows straddling two output tasks.
        for (buckets, step, bucket, parts) in [
            (1, 1, 4, 1),
            (7, 11, 8, 3),
            (66, 1019, 4, 2),
            (201, 683, 8, 3),
        ] {
            let n = buckets * bucket;
            let table = Field::zeros(store::length(buckets, step));
            let register = Register {
                matches: table.clone(),
                amounts: None,
            };
            let store = Store {
                id: (0, 0),
                rows: &table,
                table: &register,
                bucket,
                step,
            };
            let data: Vec<_> = (0..parts)
                .map(|_| (rng.bits(n * 2), B::draw(&mut rng, n)))
                .collect();
            let mut expected = vec![B::default(); table.a.len()];
            for (rows, weights) in &data {
                for (i, &v) in weights.iter().enumerate() {
                    let start = 4 * ((i / bucket) * step / 64);
                    for j in 0..128 {
                        if rows[i * 2 + j / 64] >> (j % 64) & 1 == 1 {
                            expected[start + j] = expected[start + j].add(v);
                        }
                    }
                }
            }
            let parts: Vec<_> = data
                .iter()
                .map(|(x, y)| (x.as_slice(), y.as_slice()))
                .collect();
            let mut got = vec![B::ONE; expected.len()];
            for (j, tile) in got.chunks_mut(4708).enumerate() {
                store.transpose(&parts, j * 4708, tile);
            }
            assert_eq!(got, expected);
        }
    }

    #[test]
    fn packed_store_equation_matches_separate_evaluations() {
        use crate::three_party::checked::wire::Tape;
        use crate::three_party::proof::{Batches, Coins, Schedule};

        let mut rng = Stream::for_test(812);
        let coins = || Coins {
            streams: [91, 95].map(Stream::for_test),
            salt: [173; 4],
        };
        let key = [162; 4];
        let tape = Tape::default();
        for (buckets, bucket, step, bits) in [
            (1, 4, 1, 1),
            (13, 8, 273, 19),
            (1027, 4, 1021, 53),
            (3001, 4, 1021, 21),
        ] {
            let len = store::length(buckets, step);
            let n = buckets * bucket;
            let schedule = Schedule::new(len * 2, 1, 0);
            let mut field = |n| Field {
                a: rng.bits(n),
                b: rng.bits(n),
            };
            let registers = Register {
                matches: field(len),
                amounts: Some((bits, field(len))),
            };
            let rows = [field(2 * n), field(2 * n)];
            let inputs: Vec<_> = rows.iter().map(|v| (v, B::draw(&mut rng, n))).collect();
            let mut expected = B::default();
            for &(v, ref weights) in &inputs {
                let evaluate = |table: &Field, mask| {
                    store::evaluate(step, bucket, (&v.a, &v.b), (&table.a, &table.b), mask)
                };
                let matches = evaluate(&registers.matches, (1 << 63) - 1);
                let amounts = evaluate(&registers.amounts.as_ref().unwrap().1, (1 << bits) - 1);
                for ((m, a), &w) in matches.into_iter().zip(amounts).zip(weights) {
                    expected = expected.add(w.mul(B(m, a)));
                }
            }
            let store = Store {
                id: (0, 0),
                rows: &rows[0],
                table: &registers,
                bucket,
                step,
            };
            let mut p = Build::new(
                0,
                0,
                &tape,
                Some((key, Batches::prover(schedule, key, coins()))),
            );
            store.relations(&mut p, &inputs);
            let proof = p.batch.unwrap().prove(());

            // Each neighbour holds the other end of the same link.
            let flip = |v: &Field| Field {
                a: v.b.clone(),
                b: v.a.clone(),
            };
            let registers = Register {
                matches: flip(&registers.matches),
                amounts: Some((bits, flip(&registers.amounts.unwrap().1))),
            };
            let flipped = rows.each_ref().map(flip);
            let inputs: Vec<_> = flipped
                .iter()
                .zip(inputs)
                .map(|(v, (_, w))| (v, w))
                .collect();
            let store = Store {
                id: (0, 0),
                rows: &flipped[0],
                table: &registers,
                bucket,
                step,
            };
            let checks = [View::First, View::Second].map(|view| {
                let side = usize::from(view == View::Second);
                let batch =
                    Batches::verifier(schedule, key, coins(), view, &proof.messages[side]).unwrap();
                let mut v = Build::new(side + 1, 0, &tape, Some((key, batch)));
                store.relations(&mut v, &inputs);
                let extra = if side == 0 { expected } else { B::default() };
                v.batch.unwrap().verify((), v.claim.add(extra))
            });
            let mut words = vec![];
            checks[1].write(&mut words);
            assert!(checks[0].accepts(&words));
        }
    }
}
