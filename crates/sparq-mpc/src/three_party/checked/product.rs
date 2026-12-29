//! Row products. The two sides exchange masked factors. The dealer
//! supplies the masks' subset products, sharing the terms common to
//! the value and the group indicator only once.

use super::super::{
    math::{add, mul, sub},
    proof::{Element, Prime},
};
use super::relation::Build;
use super::wire::{next, prev, rows, Board, Codec::Field, Col, Tape};

pub(super) struct Product {
    d: usize,
    n: usize,
    weights: usize,
    outputs: usize,
    masked: Vec<[Col; 2]>,
    shares: Vec<Option<[Col; 2]>>,
    sum: bool,
}

#[inline]
fn full(t: &Tape, shares: [Col; 2], i: usize) -> u64 {
    add(t.at(shares[0], i), t.at(shares[1], i))
}

impl Product {
    /// For the last, ungrouped level the full-set share is a single
    /// sum at the end of each dealer block. All other shares are vectors.
    pub(super) fn start(
        board: &mut Board,
        d: usize,
        factors: &[Vec<u64>],
        outputs: usize,
        block: Option<(&mut u64, bool)>,
    ) -> Self {
        let n = factors[0].len();
        let weights = factors.len() - outputs;
        let (p, q) = (next(d), prev(d));
        let mut masked = vec![];
        let mut shares = vec![None; (outputs + 1) << weights];
        for (j, x) in factors.iter().enumerate() {
            let masks = [p, q].map(|side| board.draw(d, side, n, Field));
            shares[1 << j] = Some(masks);
            masked.push([0, 1].map(|side| {
                let from = [p, q][side];
                let to = [q, p][side];
                board.send("row.factor", [from, to], n, Field, |t| {
                    rows(n, |i| sub(x[i], t.at(masks[side], i)))
                })
            }));
        }
        let sum = block.is_some();
        let last_set = shares.len() - 1;
        for set in 1..=last_set {
            if set.is_power_of_two() {
                continue;
            }
            let rest = set & (set - 1);
            let x = shares[rest].unwrap();
            let y = shares[set - rest].unwrap();
            let product = |t: &Tape, i| mul(full(t, x, i), full(t, y, i));
            if sum && set == last_set {
                let (total, last) = block.unwrap();
                if board.id == d {
                    for i in 0..n {
                        *total = add(*total, product(&board.tape, i));
                    }
                }
                if last {
                    let a = board.draw(d, p, 1, Field);
                    let b = board.send("row.block-product", [d, q], 1, Field, |t| {
                        vec![sub(*total, t.at(a, 0))]
                    });
                    shares[set] = Some([a, b]);
                    *total = 0;
                }
                break;
            }
            let a = board.draw(d, p, n, Field);
            let b = board.send("row.product", [d, q], n, Field, |t| {
                rows(n, |i| sub(product(t, i), t.at(a, i)))
            });
            shares[set] = Some([a, b]);
        }
        Self {
            d,
            n,
            weights,
            outputs,
            masked,
            shares,
            sum,
        }
    }

    #[inline]
    fn mask(&self, t: &Tape, side: usize, set: usize, i: usize) -> u64 {
        if set == 0 {
            return u64::from(side == 0);
        }
        t.at(self.shares[set].unwrap()[side], i)
    }

    pub(super) fn compute(&self, board: &Board) -> Vec<Vec<u64>> {
        let t = &board.tape;
        if board.id == self.d {
            return vec![vec![0; if self.sum { 1 } else { self.n }]; self.outputs];
        }
        let side = usize::from(board.id == prev(self.d));
        let common = (1 << self.weights) - 1;
        (0..self.outputs)
            .map(|j| {
                let high = 1 << (self.weights + j);
                let products = rows(self.n, |i| {
                    let mut terms = [0; 8];
                    let last = full(t, self.masked[self.weights + j], i);
                    for (set, v) in terms.iter_mut().enumerate().take(common + 1) {
                        let x = self.mask(t, side, set, i);
                        let y = if self.sum && set == common {
                            0
                        } else {
                            self.mask(t, side, set | high, i)
                        };
                        *v = add(mul(x, last), y);
                    }
                    for j in (0..self.weights).rev() {
                        let x = full(t, self.masked[j], i);
                        for set in 0..1 << j {
                            terms[set] = add(mul(terms[set], x), terms[set | 1 << j]);
                        }
                    }
                    terms[0]
                });
                if !self.sum {
                    return products;
                }
                let all = self.shares[common | high].map_or(0, |parts| t.at(parts[side], 0));
                vec![products.into_iter().fold(all, add)]
            })
            .collect()
    }

    /// The dealer proves each non-singleton from the shares of a
    /// smaller set and a singleton. A side proves x - mask, leaving
    /// a coefficient for each input to its caller.
    pub(super) fn messages(&self, ctx: &mut Build<Prime>, block: &[Prime]) -> Vec<Vec<Prime>> {
        let a = ctx.access;
        let (p, q) = (next(self.d), prev(self.d));
        if a.c == self.d {
            for set in 1..self.shares.len() {
                if set.is_power_of_two() {
                    continue;
                }
                let rest = set & (set - 1);
                let x = self.shares[rest].unwrap();
                let y = self.shares[set - rest].unwrap();
                let total = self.sum && set == self.shares.len() - 1;
                let beta = if total { vec![] } else { ctx.weights(self.n) };
                ctx.halves(self.n, p, |i, part, claim| {
                    let alpha = if total { block[0] } else { beta[i] };
                    let sent = claim.then(|| {
                        [if !total || i == 0 {
                            self.shares[set].map_or(0, |cols| a.t.at(cols[part], i))
                        } else {
                            0
                        }]
                    });
                    super::relation::products(
                        part,
                        [(alpha, a.t.at(x[part], i))],
                        a.t.at(y[part], i),
                        sent,
                    )
                });
            }
            return vec![];
        }
        let side = usize::from(a.c == q);
        let peer = [q, p][side];
        self.masked
            .iter()
            .enumerate()
            .map(|(j, m)| {
                let alpha = ctx.weights(self.n);
                let mask = self.shares[1 << j].unwrap()[side];
                ctx.rows(self.n, 0, |i, row| {
                    row.local(self.d, alpha[i].scale(a.t.at(mask, i)));
                    row.local(peer, alpha[i].scale(a.t.at(m[side], i)));
                });
                alpha
            })
            .collect()
    }

    /// Expand over subsets. A dealer knows every mask share used by
    /// this side. The other side knows the differences and, for a
    /// marker map, the coefficients after moving its permutation.
    pub(super) fn predict(&self, ctx: &mut Build<Prime>, j: usize, alpha: &[Prime]) {
        let (c, t) = (ctx.access.c, ctx.access.t);
        if c == self.d {
            return;
        }
        let side = usize::from(c == prev(self.d));
        let common = (1 << self.weights) - 1;
        let last = 1 << (self.weights + j);
        let count = (2 << self.weights) - 1 - usize::from(self.sum);
        ctx.half_rows(self.n, count, self.d, |i, part, claim, out| {
            // Two rows in the same subset order. The dealer uses its
            // mask shares, and the peer the complementary differences.
            let mut products = [1; 8];
            let (mut a, mut delta) = (Prime::default(), 0);
            if part == 1 {
                a = alpha[if self.sum { 0 } else { i }];
                for k in 0..self.weights {
                    let v = full(t, self.masked[k], i);
                    for s in 0..1 << k {
                        products[s | 1 << k] = mul(products[s], v);
                    }
                }
                delta = full(t, self.masked[self.weights + j], i);
            }
            let mut terms = out.iter_mut();
            for set in 0..=common {
                let w = products[common ^ set];
                if set != 0 {
                    *terms.next().unwrap() = if part == 0 {
                        Prime(self.mask(t, side, set, i), 0)
                    } else {
                        a.scale(mul(w, delta))
                    };
                }
                if !self.sum || set != common {
                    *terms.next().unwrap() = if part == 0 {
                        Prime(self.mask(t, side, set | last, i), 0)
                    } else {
                        a.scale(w)
                    };
                }
            }
            if claim && part == 1 && side == 0 {
                a.scale(sub(0, mul(products[common], delta)))
            } else {
                Prime::default()
            }
        });
        if self.sum {
            if let Some(shares) = self.shares[common | last] {
                ctx.rows(1, 0, |_, row| {
                    row.local(self.d, alpha[0].scale(sub(0, t.at(shares[side], 0))))
                });
            }
        }
    }
}
