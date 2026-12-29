//! Wide fold of the binary statement. Put four 16-entry groups of
//! the same bin in one column (block 16*g+x). The last, short level
//! uses zeroes in the remaining blocks. Ordinary terms and the two
//! pads occupy the last block, opposite zeroes in every other block.
//!
//! The dealer uses [x=a] and rho * gamma[g][x XOR b]. The side uses
//! T[g][x] and rho * gamma[g] * [x=t] (in either order). Each column
//! has just one rho. Accumulate its contributions as bits and nibbles
//! and multiply by gamma only after combining bins.

use std::{collections::BTreeMap, sync::Arc};

use rayon::prelude::*;

use super::super::proof::{Batches, Binary as B, Element, Initial, View};
use super::lookup::Lookup;
use super::relation::{word_sum, Build};
use super::wire::{prev, Tape};

const ZERO: B = B(0, 0);
const GROUPS: usize = 4;
pub(super) const WIDTH: usize = 16 * GROUPS;
const CENTRE: usize = WIDTH - 1;

#[derive(Default)]
pub(super) struct Packed<'t> {
    panels: Vec<Panel<'t>>,
    weights: BTreeMap<usize, Arc<Vec<B>>>,
}

struct Panel<'t> {
    rho: Arc<Vec<B>>,
    b: Positions<'t>,
    kind: Kind<'t>,
}

enum Kind<'t> {
    Shift {
        a: Positions<'t>,
        gamma: Vec<[B; 16]>,
    },
    Select {
        table: Table<'t>,
        gamma: Vec<B>,
        reversed: bool,
    },
}

/// Borrow the lookup until its fold. Only the prover, which visits
/// the same nibbles on multiple off-diagonals, materializes them, and
/// only for the duration of that one panel.
enum Positions<'t> {
    Target(&'t Lookup, &'t Tape, usize, usize, usize),
    Place(&'t Lookup, &'t Tape, usize, usize),
    #[cfg(test)]
    Explicit(Vec<u16>),
}

impl<'t> Positions<'t> {
    fn from<'a>(&'a self, start: usize, n: usize) -> impl Iterator<Item = u16> + use<'a, 't> {
        (start..start + n).map(move |i| match self {
            Self::Target(l, t, side, level, block) => {
                (l.target(t, *side, *level, i) >> (16 * block)) as u16
            }
            Self::Place(l, t, level, block) => (l.place(t, *level, i) >> (16 * block)) as u16,
            #[cfg(test)]
            Self::Explicit(v) => v[i],
        })
    }
}

/// A column of the original row-major table. The first level has
/// four words per bin and the other levels have one.
#[derive(Clone, Copy)]
struct Table<'t> {
    words: &'t [u64],
    stride: usize,
    block: usize,
}

impl Table<'_> {
    fn from(&self, start: usize) -> impl Iterator<Item = u64> + '_ {
        self.words[start * self.stride..]
            .chunks_exact(self.stride)
            .map(|row| row[self.block])
    }
}

/// Sums of a subset of at most eight elements.
fn subsets(base: &[B]) -> [B; 256] {
    let mut values = [ZERO; 256];
    for (i, &x) in base.iter().enumerate() {
        let (low, high) = values.split_at_mut(1 << i);
        for (y, &v) in high.iter_mut().zip(low.iter()) {
            *y = v.add(x);
        }
    }
    values
}

#[inline]
fn nibble(word: u64, j: usize) -> usize {
    (word >> (4 * j) & 15) as usize
}

impl Panel<'_> {
    fn shifts(&self, masks: &[u16], offsets: &[u16], gamma: &[[B; 16]], c: &mut [B]) {
        // One pass over the weights per left group. All the right
        // histograms for this group fit together in the L1 cache.
        let mut histograms = vec![[[ZERO; 16]; 16]; gamma.len()];
        for g in 0..gamma.len() {
            histograms.fill([[ZERO; 16]; 16]);
            for ((&a, &b), &rho) in masks.iter().zip(offsets).zip(self.rho.iter()) {
                let row = nibble(a.into(), g);
                for (h, bins) in histograms.iter_mut().enumerate() {
                    let v = &mut bins[row][nibble(b.into(), h)];
                    *v = v.add(rho);
                }
            }
            for (h, (entries, bins)) in gamma.iter().zip(&histograms).enumerate() {
                for x in 0..16 {
                    let shifted: [B; 16] = std::array::from_fn(|b| entries[x ^ b]);
                    for (a, row) in bins.iter().enumerate() {
                        let d = CENTRE + 16 * g + a - 16 * h - x;
                        c[d] = c[d].add(B::dot(row, &shifted));
                    }
                }
            }
        }
    }

    fn selects(&self, table: Table<'_>, places: &[u16], gamma: &[B], reversed: bool, c: &mut [B]) {
        // T(X) X^(63-16h-t) has the bits of T shifted by 15-t,
        // starting at degree 48-16h. Bucket whole bytes of that shift.
        let mut buckets = vec![[ZERO; 256]; 2 * (gamma.len() + 1)];
        for (h, &weight) in gamma.iter().enumerate() {
            buckets.fill([ZERO; 256]);
            for ((table, &position), &rho) in table.from(0).zip(places).zip(self.rho.iter()) {
                let bits = u128::from(table) << (15 - nibble(position.into(), h));
                for (bucket, byte) in buckets.iter_mut().zip(bits.to_le_bytes()) {
                    let v = &mut bucket[byte as usize];
                    *v = v.add(rho);
                }
            }
            // The upper half sums the bins with the high bit set.
            // Merge it into the lower half to repeat for the next bit.
            for (byte, bucket) in buckets.iter_mut().enumerate() {
                for j in (0..8).rev() {
                    let (lo, hi) = bucket.split_at_mut(1 << j);
                    let mut sum = ZERO;
                    for (x, &y) in lo.iter_mut().zip(hi.iter()) {
                        sum = sum.add(y);
                        *x = x.add(y);
                    }
                    let bit = 8 * byte + j;
                    if bit < 16 * gamma.len() + 15 {
                        let d = WIDTH - 16 * (h + 1) + bit;
                        let d = if reversed { 2 * CENTRE - d } else { d };
                        c[d] = c[d].add(sum.mul(weight));
                    }
                }
            }
        }
    }

    fn accumulate(&self, c: &mut [B]) {
        let n = self.rho.len();
        let b: Vec<_> = self.b.from(0, n).collect();
        match &self.kind {
            Kind::Shift { a, gamma } => {
                let a: Vec<_> = a.from(0, n).collect();
                self.shifts(&a, &b, gamma, c);
            }
            Kind::Select {
                table,
                gamma,
                reversed,
            } => self.selects(*table, &b, gamma, *reversed, c),
        }
    }

    fn fill(
        &self,
        side: usize,
        start: usize,
        powers: &[B; WIDTH],
        bytes: &[[B; 256]],
        out: &mut [B],
    ) {
        // On the weighted side, rho is common to all groups of a bin.
        let mut values = [[ZERO; 16]; GROUPS];
        let n = out.len();
        match &self.kind {
            Kind::Shift { a, gamma } if side == 0 => {
                for (x, a) in out.iter_mut().zip(a.from(start, n)) {
                    *x = (0..gamma.len())
                        .fold(ZERO, |v, g| v.add(powers[16 * g + nibble(a.into(), g)]));
                }
                return;
            }
            Kind::Shift { gamma, .. } => {
                for (g, entries) in gamma.iter().enumerate() {
                    for b in 0..16 {
                        values[g][b] = (0..16)
                            .fold(ZERO, |v, x| v.add(powers[16 * g + x].mul(entries[x ^ b])));
                    }
                }
            }
            Kind::Select {
                table, reversed, ..
            } if side == usize::from(*reversed) => {
                for (x, table) in out.iter_mut().zip(table.from(start)) {
                    *x = bytes
                        .iter()
                        .zip(table.to_le_bytes())
                        .fold(ZERO, |v, (sums, byte)| v.add(sums[byte as usize]));
                }
                return;
            }
            Kind::Select { gamma, .. } => {
                for (g, &weight) in gamma.iter().enumerate() {
                    for x in 0..16 {
                        values[g][x] = powers[16 * g + x].mul(weight);
                    }
                }
            }
        }
        for (x, b) in out.iter_mut().zip(self.b.from(start, n)) {
            *x = (0..GROUPS).fold(ZERO, |v, g| v.add(values[g][nibble(b.into(), g)]));
        }
        B::multiply_assign(out, &self.rho[start..][..n]);
    }
}

impl Initial<B> for Packed<'_> {
    fn crosses(&self) -> Vec<B> {
        // Keep the accumulator off the stack throughout Rayon's
        // recursive splitting, including for a long list of panels.
        let empty = || vec![ZERO; 2 * WIDTH - 1];
        let mut c = self
            .panels
            .par_iter()
            .fold(empty, |mut c, panel| {
                panel.accumulate(&mut c);
                c
            })
            .reduce(empty, |mut x, y| {
                for (a, b) in x.iter_mut().zip(y) {
                    *a = a.add(b);
                }
                x
            });
        c.remove(CENTRE);
        c
    }

    fn evaluate(self, r: B, out: &mut Batches<B>) {
        let mut forwards = [B::ONE; WIDTH];
        for i in 1..WIDTH {
            forwards[i] = forwards[i - 1].mul(r);
        }
        let mut backwards = forwards;
        backwards.reverse();
        let powers = [forwards, backwards];
        // Keep the two byte tables on the heap. Nested array::map
        // temporaries are large on the worker stack in debug builds.
        let tables = powers
            .each_ref()
            .map(|v| v.chunks_exact(8).map(subsets).collect::<Vec<_>>());
        for panel in self.panels {
            out.rows(panel.rho.len(), 1, |start, _, left, right| {
                for (side, dest) in [left, right].into_iter().enumerate() {
                    if dest.is_empty() {
                        continue;
                    }
                    dest.par_chunks_mut(16384)
                        .enumerate()
                        .for_each(|(j, chunk)| {
                            panel.fill(
                                side,
                                start + j * 16384,
                                &powers[side],
                                &tables[side],
                                chunk,
                            );
                        });
                }
            });
        }
    }
}

impl<'t> Packed<'t> {
    /// Every coefficient is a product of two draws. The first is (range length, bin).
    /// The second is (lookup, level, group, entry) for a dealer and
    /// (lookup, level, group) for a side. Fresh gammas per lookup keep
    /// every monomial distinct even when several ranges reuse rho.
    pub(super) fn equality(&mut self, ctx: &mut Build<'t, B>, l: &'t Lookup) {
        debug_assert!(!l.test.comparison());
        let n = l.r.n;
        let c = ctx.access.c;
        let dealer = l.r.dealer;
        let t = ctx.access.t;
        let view = ctx.access.view;
        let sides = l.r.sides();
        let rho = self
            .weights
            .entry(n)
            .or_insert_with(|| Arc::new(ctx.draw(n)));
        for (level, groups) in [16usize, 4, 1].into_iter().enumerate() {
            let stride = groups.div_ceil(GROUPS);
            ctx.wide += stride * n;
            if ctx.count {
                continue;
            }
            let layer = &l.levels[level];
            if c == dealer {
                let gammas = ctx.draw(16 * groups);
                // Only the verifiers need the right-hand side of the claim.
                if view != View::Prover {
                    let side = usize::from(view == View::Second);
                    let tables = t.read(layer.tables[side]);
                    let sums: Vec<_> = gammas.chunks(8).map(subsets).collect();
                    let local = word_sum(rho, |i| {
                        let mut bits = ZERO;
                        let row = &tables[i * stride..][..stride];
                        for (&word, chunk) in row.iter().zip(sums.chunks(8)) {
                            for (sum, b) in chunk.iter().zip(word.to_le_bytes()) {
                                bits = bits.add(sum[b as usize]);
                            }
                        }
                        bits
                    });
                    ctx.local(sides[side], local);
                }
                for (j, coeff) in gammas.chunks(WIDTH).enumerate() {
                    let gamma = coeff
                        .chunks_exact(16)
                        .map(|c| c.try_into().unwrap())
                        .collect();
                    self.panels.push(Panel {
                        rho: rho.clone(),
                        b: Positions::Target(l, t, 1, level, j),
                        kind: Kind::Shift {
                            gamma,
                            a: Positions::Target(l, t, 0, level, j),
                        },
                    });
                }
            } else {
                let j = l.r.index(c);
                let peer = sides[1 - j];
                let gamma = ctx.draw(groups);
                if view != View::Prover {
                    let left = subsets(&gamma[..groups.min(8)]);
                    let right = subsets(&gamma[groups.min(8)..]);
                    let (who, col) = if ctx.access.sees(dealer) {
                        (dealer, layer.pads[j])
                    } else {
                        (peer, layer.answers.unwrap()[j])
                    };
                    let words = t.read(col);
                    let local = word_sum(rho, |i| {
                        let w = words[i] as usize;
                        left[w & 255].add(right[w >> 8])
                    });
                    ctx.local(who, local);
                }
                for (block, coeff) in gamma.chunks(GROUPS).enumerate() {
                    self.panels.push(Panel {
                        rho: rho.clone(),
                        b: Positions::Place(l, t, level, block),
                        kind: Kind::Select {
                            gamma: coeff.to_vec(),
                            reversed: dealer == prev(c),
                            table: Table {
                                words: t.read(layer.tables[j]),
                                stride,
                                block,
                            },
                        },
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::three_party::math::Stream;

    #[test]
    fn expanded_vectors_and_all_off_diagonals() {
        let mut random = Stream::for_test(11);
        for n in [1, 7, 37, 257] {
            let rho = Arc::new(B::draw(&mut random, n));
            let mut storage: Vec<_> = (0..12).map(|_| random.bits(n * 4)).collect();
            for (idx, words) in storage.iter_mut().enumerate() {
                for v in words {
                    *v &= u64::MAX >> (64 - 16 * (idx / 3 + 1));
                }
            }
            let mut packed = Packed::default();
            let mut matrix: [Vec<Vec<B>>; 2] = std::array::from_fn(|_| vec![vec![]; WIDTH]);
            for groups in [1, 2, 3, 4] {
                let gamma = B::draw(&mut random, 16 * groups);
                for k in 0..3 {
                    let stride = if k == 2 { 1 } else { 4 };
                    let block = if stride == 4 { groups - 1 } else { 0 };
                    let mut a: Vec<_> = storage[(groups - 1) * 3 + k]
                        .chunks_exact(stride)
                        .map(|w| w[block])
                        .take(n)
                        .collect();
                    let b: Vec<u16> = random.bits(n).iter().map(|&x| x as u16).collect();
                    for (i, x) in a.iter_mut().enumerate() {
                        *x &= u64::MAX >> (64 - 16 * groups);
                        let [pcols, qcols] = &mut matrix;
                        for (col, (pcol, qcol)) in pcols.iter_mut().zip(qcols).enumerate() {
                            let (g, j) = (col / 16, col % 16);
                            let y = (b[i] as usize >> (4 * g)) & 15;
                            let (p, q) = if g >= groups {
                                (ZERO, ZERO)
                            } else if k == 0 {
                                let bit = usize::from((*x >> (4 * g) & 15) as u8);
                                (
                                    if j == bit { B::ONE } else { ZERO },
                                    rho[i].mul(gamma[16 * g + (j ^ y)]),
                                )
                            } else {
                                let v = B(*x >> col & 1, 0);
                                let w = if j == y { rho[i].mul(gamma[g]) } else { ZERO };
                                if k == 1 {
                                    (v, w)
                                } else {
                                    (w, v)
                                }
                            };
                            pcol.push(p);
                            qcol.push(q);
                        }
                    }
                    let kind = if k == 0 {
                        Kind::Shift {
                            a: Positions::Explicit(a.into_iter().map(|x| x as u16).collect()),
                            gamma: gamma
                                .chunks_exact(16)
                                .map(|c| c.try_into().unwrap())
                                .collect(),
                        }
                    } else {
                        Kind::Select {
                            gamma: gamma[..groups].to_vec(),
                            reversed: k == 2,
                            table: Table {
                                words: &storage[(groups - 1) * 3 + k][..n * stride],
                                stride,
                                block,
                            },
                        }
                    };
                    packed.panels.push(Panel {
                        rho: rho.clone(),
                        b: Positions::Explicit(b),
                        kind,
                    });
                }
            }
            let mut coeff = vec![ZERO; 2 * WIDTH - 1];
            for (i, p) in matrix[0].iter().enumerate() {
                for (j, q) in matrix[1].iter().enumerate() {
                    for (&x, &y) in p.iter().zip(q) {
                        if x != ZERO && y != ZERO {
                            coeff[i + CENTRE - j] = coeff[i + CENTRE - j].add(x.mul(y));
                        }
                    }
                }
            }
            coeff.remove(CENTRE);
            assert_eq!(packed.crosses(), coeff);
            let r = B::draw(&mut random, 1)[0];
            let vectors = crate::three_party::proof::batch_values(packed, r);
            for (side, mut blocks) in matrix.into_iter().enumerate() {
                if side == 0 {
                    blocks.reverse();
                }
                for (j, &actual) in vectors[side].iter().enumerate() {
                    let expected = blocks.iter().fold(ZERO, |a, x| a.mul(r).add(x[j]));
                    assert_eq!(actual, expected);
                }
            }
        }
    }
}
